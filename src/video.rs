//! Videos the web engine cannot play.
//!
//! The engine has no `H.264` or `AAC` decoder, which `WhatsApp` uses for its videos. The page bridge hands
//! such a video over in parts; once it is complete it plays in a Wazzup window, in the system video
//! player, or goes back to the page converted to `WebM` with the system's ffmpeg.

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
use crate::i18n::t;
use crate::preferences::{PreferenceStore, VideoPlayback};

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

/// Shows a finished video inside the main window.
pub type Presenter = Rc<dyn Fn(&Path)>;

pub struct VideoCenter {
    store: Rc<PreferenceStore>,
    surface: BrowserSurface,
    application: adw::Application,
    present: Presenter,
    incoming: RefCell<HashMap<u64, (Assembly, bool)>>,
    this: Weak<Self>,
}

impl VideoCenter {
    pub fn new(
        store: &Rc<PreferenceStore>,
        surface: &BrowserSurface,
        application: &adw::Application,
        present: Presenter,
    ) -> Rc<Self> {
        clear_folder();
        Rc::new_cyclic(|this| Self {
            store: Rc::clone(store),
            surface: surface.clone(),
            application: application.clone(),
            present,
            incoming: RefCell::new(HashMap::new()),
            this: this.clone(),
        })
    }

    pub fn mode(&self) -> VideoPlayback {
        self.store.snapshot().video_playback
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
        match self.mode() {
            VideoPlayback::System => open_in_system_player(path, self.parent().as_ref()),
            VideoPlayback::Window | VideoPlayback::Convert => (self.present)(path),
        }
    }

    fn parent(&self) -> Option<gtk::Window> {
        self.application.active_window()
    }

    fn convert(&self, id: u64, source: PathBuf) {
        let Some(ffmpeg) = glib::find_program_in_path("ffmpeg") else {
            tracing::warn!("ffmpeg is not installed, playing the video in a window instead");
            self.surface
                .run_page_script(&PageMessage::video_failed_script(id));
            (self.present)(&source);
            return;
        };
        let target = source.with_extension("webm");
        let arguments = conversion_arguments(&ffmpeg, &source, &target);
        let process = gio::Subprocess::newv(
            &arguments
                .iter()
                .map(std::ffi::OsStr::new)
                .collect::<Vec<_>>(),
            gio::SubprocessFlags::STDERR_PIPE | gio::SubprocessFlags::STDOUT_SILENCE,
        );
        let process = match process {
            Ok(process) => process,
            Err(error) => {
                tracing::warn!(%error, "cannot start ffmpeg");
                self.surface
                    .run_page_script(&PageMessage::video_failed_script(id));
                return;
            }
        };
        tracing::info!(id, "converting a video for the page");
        let this = self.this.clone();
        let running = process.clone();
        running.communicate_utf8_async(None, None::<&gio::Cancellable>, move |outcome| {
            let Some(this) = this.upgrade() else {
                return;
            };
            let succeeded = outcome.is_ok() && process.is_successful();
            if !succeeded {
                let detail = outcome
                    .ok()
                    .and_then(|(_, errors)| errors)
                    .map_or_default(|errors| errors.to_string());
                tracing::warn!(detail = %detail.trim(), "ffmpeg could not convert the video");
                this.surface
                    .run_page_script(&PageMessage::video_failed_script(id));
                (this.present)(&source);
                return;
            }
            this.send_back(id, &target);
            let _ = std::fs::remove_file(&source);
            let _ = std::fs::remove_file(&target);
        });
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
    arguments.push(target.to_path_buf());
    arguments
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

/// GTK's own player, shown over the chat in the main window. It decodes through the system's
/// `GStreamer`, so it needs its `H.264` and `AAC` plugins.
pub struct VideoView {
    root: gtk::Widget,
    media: gtk::MediaFile,
}

impl VideoView {
    /// `close` runs when the person closes the video, with Escape or the close button.
    pub fn new(path: &Path, close: Rc<dyn Fn()>) -> Self {
        let file = gio::File::for_path(path);
        let media = gtk::MediaFile::for_file(&file);
        let video = gtk::Video::builder()
            .media_stream(&media)
            .autoplay(true)
            .graphics_offload(gtk::GraphicsOffloadEnabled::Enabled)
            .vexpand(true)
            .hexpand(true)
            .build();
        let fallback = adw::StatusPage::builder()
            .icon_name("video-x-generic-symbolic")
            .title(t("Cannot Play This Video"))
            .description(t(
                "The system lacks the codecs for this format. Install the GStreamer plugins for H.264 and AAC, or open the video in another player.",
            ))
            .build();
        let open_outside = gtk::Button::builder()
            .label(t("Open in Video Player"))
            .halign(gtk::Align::Center)
            .css_classes(["pill", "suggested-action"])
            .build();
        fallback.set_child(Some(&open_outside));
        let pages = gtk::Stack::new();
        pages.add_named(&video, Some("video"));
        pages.add_named(&fallback, Some("fallback"));

        let close_button = gtk::Button::builder()
            .icon_name("window-close-symbolic")
            .tooltip_text(t("Close Video"))
            .halign(gtk::Align::End)
            .valign(gtk::Align::Start)
            .margin_top(12)
            .margin_end(12)
            .css_classes(["circular", "osd"])
            .build();
        let layer = gtk::Overlay::builder()
            .child(&pages)
            .focusable(true)
            .css_classes(["video-layer"])
            .build();
        layer.add_overlay(&close_button);
        style_layer();

        media.connect_prepared_notify(|media| {
            if media.is_prepared() {
                tracing::info!(
                    seconds = media.duration() / 1_000_000,
                    video = media.has_video(),
                    audio = media.has_audio(),
                    "playing a video"
                );
            }
        });
        media.connect_error_notify(move |media| {
            if let Some(error) = media.error() {
                tracing::warn!(%error, "cannot play this video in Wazzup");
                media.set_playing(false);
                pages.set_visible_child_name("fallback");
            }
        });
        {
            let path = path.to_path_buf();
            let close = Rc::clone(&close);
            open_outside.connect_clicked(move |button| {
                let parent = button.root().and_downcast::<gtk::Window>();
                open_in_system_player(&path, parent.as_ref());
                close();
            });
        }
        {
            let close = Rc::clone(&close);
            close_button.connect_clicked(move |_| close());
        }
        let keys = gtk::EventControllerKey::new();
        {
            let media = media.clone();
            keys.connect_key_pressed(move |_, key, _, _| {
                match key {
                    gtk::gdk::Key::Escape => close(),
                    gtk::gdk::Key::space => media.set_playing(!media.is_playing()),
                    _ => return glib::Propagation::Proceed,
                }
                glib::Propagation::Stop
            });
        }
        layer.add_controller(keys);
        Self {
            root: layer.upcast(),
            media,
        }
    }

    pub fn widget(&self) -> &gtk::Widget {
        &self.root
    }

    pub fn stop(&self) {
        self.media.set_playing(false);
        self.media.clear();
    }
}

fn style_layer() {
    thread_local! {
        static STYLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    if STYLED.replace(true) {
        return;
    }
    let Some(display) = gtk::gdk::Display::default() else {
        return;
    };
    let provider = gtk::CssProvider::new();
    provider.load_from_string(".video-layer { background-color: rgba(0, 0, 0, 0.92); }");
    gtk::style_context_add_provider_for_display(
        &display,
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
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
    }
}
