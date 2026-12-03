const MICROPHONE: u32 = 1;
const CAMERA: u32 = 2;
const SCREEN_AUDIO: u32 = 4;
const SCREEN_VIDEO: u32 = 8;

const PROMPT_CAMERA: u32 = 1 << 2;
const PROMPT_CLIPBOARD: u32 = 1 << 4;
const PROMPT_TOP_LEVEL_STORAGE: u32 = 1 << 5;
const PROMPT_DISK_QUOTA: u32 = 1 << 6;
const PROMPT_MICROPHONE: u32 = 1 << 12;
const PROMPT_MULTIPLE_DOWNLOADS: u32 = 1 << 14;
const PROMPT_NOTIFICATIONS: u32 = 1 << 15;
const PROMPT_STORAGE_ACCESS: u32 = 1 << 20;
const PROMPT_ALWAYS_ALLOWED: u32 = PROMPT_CLIPBOARD
    | PROMPT_TOP_LEVEL_STORAGE
    | PROMPT_DISK_QUOTA
    | PROMPT_MULTIPLE_DOWNLOADS
    | PROMPT_NOTIFICATIONS
    | PROMPT_STORAGE_ACCESS;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[allow(clippy::struct_excessive_bools)]
pub struct MediaAccess {
    pub microphone: bool,
    pub camera: bool,
    pub screen: bool,
}

impl MediaAccess {
    pub fn restrict_mask(self, requested: u32) -> u32 {
        let mut allowed = 0;
        if self.microphone {
            allowed |= MICROPHONE;
        }
        if self.camera {
            allowed |= CAMERA;
        }
        if self.screen {
            allowed |= SCREEN_AUDIO | SCREEN_VIDEO;
        }
        requested & allowed
    }

    pub fn allows_prompt(self, requested: u32) -> bool {
        let mut allowed = PROMPT_ALWAYS_ALLOWED;
        if self.microphone {
            allowed |= PROMPT_MICROPHONE;
        }
        if self.camera {
            allowed |= PROMPT_CAMERA;
        }
        requested != 0 && requested & !allowed == 0
    }
}

#[cfg(test)]
mod tests {
    use super::MediaAccess;

    #[test]
    fn screen_sharing_covers_audio_and_video() {
        let screen_only = MediaAccess {
            screen: true,
            ..MediaAccess::default()
        };
        assert_eq!(screen_only.restrict_mask(15), 12);
    }

    #[test]
    fn prompts_follow_preferences() {
        let nothing = MediaAccess::default();
        assert!(nothing.allows_prompt(1 << 15));
        assert!(nothing.allows_prompt((1 << 4) | (1 << 14)));
        assert!(!nothing.allows_prompt(1 << 12));
        assert!(!nothing.allows_prompt(1 << 8));
        assert!(!nothing.allows_prompt(0));
        let microphone = MediaAccess {
            microphone: true,
            ..MediaAccess::default()
        };
        assert!(microphone.allows_prompt((1 << 12) | (1 << 15)));
        assert!(!microphone.allows_prompt((1 << 12) | (1 << 2)));
    }

    #[test]
    fn keeps_only_allowed_devices() {
        let microphone_only = MediaAccess {
            microphone: true,
            ..MediaAccess::default()
        };
        assert_eq!(microphone_only.restrict_mask(3), 1);
        assert_eq!(MediaAccess::default().restrict_mask(15), 0);
    }
}
