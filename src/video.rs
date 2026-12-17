//! Videos the web engine cannot play.
//!
//! The engine has no `H.264` or `AAC` decoder, which `WhatsApp` uses for its videos. The page bridge hands
//! such a video over in parts; once it is complete it goes back to the page converted to `WebM` with
//! the system's ffmpeg, or opens in the system video player.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::File;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use gtk::{gio, glib};

use crate::browser::BrowserSurface;
use crate::config::APP_ID;
use crate::engine::PageMessage;

/// Size of each part sent back to the page, before base64.
const PART_SIZE: usize = 512 * 1024;

pub fn folder() -> PathBuf {
    glib::user_cache_dir().join(APP_ID).join("videos")
}

/// Videos stay until the next start, since an outside player may still be showing one.
pub fn clear_folder() {
    let folder = folder();
    if let Err(error) = std::fs::remove_dir_all(&folder)
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, "cannot clear the video folder");
    }
}

/// Collects the parts of one video in order, into a file.
#[derive(Debug)]
pub struct Assembly {
    path: PathBuf,
    file: File,
    next: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub enum AssemblyError {
    OutOfOrder,
    BadData,
    Disk(String),
}

impl Assembly {
    pub fn create(path: PathBuf) -> std::io::Result<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let file = File::create(&path)?;
        Ok(Self {
            path,
            file,
            next: 0,
        })
    }

    pub fn append(&mut self, index: u32, data: &str) -> Result<(), AssemblyError> {
        if index != self.next {
            return Err(AssemblyError::OutOfOrder);
        }
        let bytes = STANDARD.decode(data).map_err(|_| AssemblyError::BadData)?;
        self.file
            .write_all(&bytes)
            .map_err(|error| AssemblyError::Disk(error.to_string()))?;
        self.next += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<PathBuf, AssemblyError> {
        self.file
            .flush()
            .map_err(|error| AssemblyError::Disk(error.to_string()))?;
        Ok(self.path)
    }
}

pub struct VideoCenter {
    surface: BrowserSurface,
    application: adw::Application,
    incoming: RefCell<HashMap<u64, (Assembly, bool)>>,
    this: Weak<Self>,
}

impl VideoCenter {
    pub fn new(surface: &BrowserSurface, application: &adw::Application) -> Rc<Self> {
        clear_folder();
        Rc::new_cyclic(|this| Self {
            surface: surface.clone(),
            application: application.clone(),
            incoming: RefCell::new(HashMap::new()),
            this: this.clone(),
        })
    }

    pub fn receive(&self, id: u64, index: u32, last: bool, data: &str, convert: bool) {
        let mut incoming = self.incoming.borrow_mut();
        if index == 0 {
            let path = folder().join(format!("{}-{id}.mp4", std::process::id()));
            match Assembly::create(path) {
                Ok(assembly) => {
                    incoming.insert(id, (assembly, convert));
                }
                Err(error) => {
                    tracing::warn!(%error, "cannot store a video");
                    drop(incoming);
                    self.give_up(id, convert);
                    return;
                }
            }
        }
        let Some((assembly, _)) = incoming.get_mut(&id) else {
            return;
        };
        if let Err(error) = assembly.append(index, data) {
            tracing::warn!(?error, "video transfer failed");
            incoming.remove(&id);
            drop(incoming);
            self.give_up(id, convert);
            return;
        }
        if !last {
            return;
        }
        let Some((assembly, convert)) = incoming.remove(&id) else {
            return;
        };
        drop(incoming);
        match assembly.finish() {
            Ok(path) if convert => self.convert(id, path),
            Ok(path) => self.play(&path),
            Err(error) => {
                tracing::warn!(?error, "video transfer failed");
                self.give_up(id, convert);
            }
        }
    }

    fn give_up(&self, id: u64, convert: bool) {
        if convert {
            self.surface
                .run_page_script(&PageMessage::video_failed_script(id));
        }
    }

    fn play(&self, path: &Path) {
        open_in_system_player(path, self.parent().as_ref());
    }

    fn parent(&self) -> Option<gtk::Window> {
        self.application.active_window()
    }

    fn convert(&self, id: u64, source: PathBuf) {
        let Some(ffmpeg) = glib::find_program_in_path("ffmpeg") else {
            tracing::warn!("ffmpeg is not installed, showing the video another way");
            self.surface
                .run_page_script(&PageMessage::video_failed_script(id));
            self.play_without_conversion(&source);
            return;
        };
        let this = self.this.clone();
        glib::spawn_future_local(async move {
            let seconds = duration_of(&source).await;
            let target = source.with_extension("webm");
            let arguments = conversion_arguments(&ffmpeg, &source, &target);
            tracing::info!(id, ?seconds, "converting a video for the page");
            let converted = run_conversion(&arguments, |done| {
                if let Some(this) = this.upgrade() {
                    let fraction = seconds.map(|total| (done / total).clamp(0.0, 1.0));
                    this.surface
                        .run_page_script(&PageMessage::video_progress_script(id, fraction));
                }
            })
            .await;
            let Some(this) = this.upgrade() else {
                return;
            };
            match converted {
                Ok(()) => this.send_back(id, &target),
                Err(error) => {
                    tracing::warn!(%error, "ffmpeg could not convert the video");
                    this.surface
                        .run_page_script(&PageMessage::video_failed_script(id));
                    this.play_without_conversion(&source);
                    return;
                }
            }
            let _ = std::fs::remove_file(&source);
            let _ = std::fs::remove_file(&target);
        });
    }

    fn play_without_conversion(&self, path: &Path) {
        self.play(path);
    }

    fn send_back(&self, id: u64, path: &Path) {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) => {
                tracing::warn!(%error, "cannot read the converted video");
                self.surface
                    .run_page_script(&PageMessage::video_failed_script(id));
                return;
            }
        };
        let parts = bytes.chunks(PART_SIZE).collect::<Vec<_>>();
        let count = parts.len().max(1);
        if parts.is_empty() {
            self.surface
                .run_page_script(&PageMessage::video_part_script(id, "", true));
        }
        for (index, part) in parts.into_iter().enumerate() {
            let encoded = STANDARD.encode(part);
            self.surface
                .run_page_script(&PageMessage::video_part_script(
                    id,
                    &encoded,
                    index + 1 == count,
                ));
        }
    }
}

pub fn conversion_arguments(ffmpeg: &Path, source: &Path, target: &Path) -> Vec<PathBuf> {
    let mut arguments: Vec<PathBuf> = vec![ffmpeg.to_path_buf()];
    arguments.extend(
        ["-nostdin", "-y", "-loglevel", "error", "-i"]
            .into_iter()
            .map(PathBuf::from),
    );
    arguments.push(source.to_path_buf());
    arguments.extend(
        [
            "-c:v",
            "libvpx-vp9",
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-row-mt",
            "1",
            "-crf",
            "32",
            "-b:v",
            "0",
            "-c:a",
            "libopus",
            "-b:a",
            "96k",
        ]
        .into_iter()
        .map(PathBuf::from),
    );
    arguments.extend(
        ["-progress", "pipe:1", "-nostats"]
            .into_iter()
            .map(PathBuf::from),
    );
    arguments.push(target.to_path_buf());
    arguments
}

/// Length in seconds, from the ffprobe that comes with ffmpeg; `None` when it cannot tell.
async fn duration_of(path: &Path) -> Option<f64> {
    let ffprobe = glib::find_program_in_path("ffprobe")?;
    let arguments = [
        ffprobe.as_os_str(),
        "-v".as_ref(),
        "error".as_ref(),
        "-show_entries".as_ref(),
        "format=duration".as_ref(),
        "-of".as_ref(),
        "csv=p=0".as_ref(),
        path.as_os_str(),
    ];
    let process = gio::Subprocess::newv(&arguments, gio::SubprocessFlags::STDOUT_PIPE).ok()?;
    let (output, _) = process.communicate_utf8_future(None).await.ok()?;
    output?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|seconds| *seconds > 0.0)
}

/// Runs ffmpeg and reports the seconds converted so far, from its `-progress` lines.
async fn run_conversion(arguments: &[PathBuf], progress: impl Fn(f64)) -> Result<(), String> {
    let arguments: Vec<&std::ffi::OsStr> = arguments.iter().map(AsRef::as_ref).collect();
    let process = gio::Subprocess::newv(
        &arguments,
        gio::SubprocessFlags::STDOUT_PIPE | gio::SubprocessFlags::STDERR_SILENCE,
    )
    .map_err(|error| error.to_string())?;
    if let Some(output) = process.stdout_pipe() {
        let lines = gio::DataInputStream::new(&output);
        while let Ok(Some(line)) = lines.read_line_utf8_future(glib::Priority::DEFAULT).await {
            if let Some(seconds) = progress_seconds(&line) {
                progress(seconds);
            }
        }
    }
    process
        .wait_check_future()
        .await
        .map_err(|error| error.to_string())
}

pub fn progress_seconds(line: &str) -> Option<f64> {
    let micros = line
        .strip_prefix("out_time_us=")?
        .trim()
        .parse::<f64>()
        .ok()?;
    (micros >= 0.0).then_some(micros / 1_000_000.0)
}

fn open_in_system_player(path: &Path, parent: Option<&gtk::Window>) {
    gtk::FileLauncher::new(Some(&gio::File::for_path(path))).launch(
        parent,
        None::<&gio::Cancellable>,
        |outcome| {
            if let Err(error) = outcome {
                tracing::warn!(%error, "cannot open the video player");
            }
        },
    );
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{Assembly, AssemblyError, conversion_arguments};

    fn scratch(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!("wazzup-video-test-{}", std::process::id()))
            .join(name)
    }

    #[test]
    fn joins_parts_in_order() {
        let path = scratch("joined.mp4");
        let mut assembly = Assembly::create(path.clone()).unwrap();
        assembly.append(0, "aGVsbG8g").unwrap();
        assembly.append(1, "d29ybGQ=").unwrap();
        let finished = assembly.finish().unwrap();
        assert_eq!(std::fs::read_to_string(&finished).unwrap(), "hello world");
        std::fs::remove_file(finished).unwrap();
    }

    #[test]
    fn refuses_missing_parts_and_bad_data() {
        let mut assembly = Assembly::create(scratch("broken.mp4")).unwrap();
        assert_eq!(assembly.append(1, "aGk="), Err(AssemblyError::OutOfOrder));
        assert_eq!(
            assembly.append(0, "not base64!"),
            Err(AssemblyError::BadData)
        );
        std::fs::remove_file(assembly.finish().unwrap()).unwrap();
    }

    #[test]
    fn converts_to_webm_without_reading_input() {
        let arguments = conversion_arguments(
            Path::new("/usr/bin/ffmpeg"),
            Path::new("/cache/1.mp4"),
            Path::new("/cache/1.webm"),
        );
        let text: Vec<_> = arguments
            .iter()
            .map(|part| part.to_string_lossy())
            .collect();
        assert_eq!(text.first().map(AsRef::as_ref), Some("/usr/bin/ffmpeg"));
        assert!(text.iter().any(|part| part == "-nostdin"));
        assert!(text.iter().any(|part| part == "libvpx-vp9"));
        assert_eq!(text.last().map(AsRef::as_ref), Some("/cache/1.webm"));
        assert!(text.iter().any(|part| part == "-progress"));
    }

    #[test]
    fn reads_progress_lines() {
        assert_eq!(super::progress_seconds("out_time_us=2500000"), Some(2.5));
        assert_eq!(super::progress_seconds("out_time_us=N/A"), None);
        assert_eq!(super::progress_seconds("frame=12"), None);
    }
}
