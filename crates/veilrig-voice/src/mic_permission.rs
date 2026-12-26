//! May this app use the microphone? Only macOS can be asked before the microphone is opened.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MicPermission {
    /// Allowed, or this system does not say (Windows and Linux: opening the microphone tells).
    Granted,
    /// Refused, by the person or by a rule of this computer. macOS then delivers pure silence.
    Denied,
    /// Not asked yet: call [`request`].
    Unknown,
}

/// The current answer. Never shows anything.
pub fn status() -> MicPermission {
    #[cfg(target_os = "macos")]
    {
        mac::status()
    }
    #[cfg(not(target_os = "macos"))]
    {
        MicPermission::Granted
    }
}

/// Ask for the microphone. macOS shows its own question the first time and calls `done` with the
/// answer, on a thread of its own; once answered, it calls `done` at once without asking again
/// (a refusal can then only be changed in System Settings > Privacy & Security > Microphone).
/// Elsewhere `done(true)` is called right away.
pub fn request(done: impl FnOnce(bool) + Send + 'static) {
    #[cfg(target_os = "macos")]
    mac::request(done);
    #[cfg(not(target_os = "macos"))]
    done(true);
}

#[cfg(target_os = "macos")]
mod mac {
    use super::MicPermission;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};
    use std::sync::Mutex;

    pub fn status() -> MicPermission {
        // SAFETY: a constant exported by AVFoundation, valid for the life of the process.
        let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
            return MicPermission::Unknown;
        };
        // SAFETY: a class method without preconditions for the audio media type.
        match unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) } {
            AVAuthorizationStatus::Authorized => MicPermission::Granted,
            AVAuthorizationStatus::Denied | AVAuthorizationStatus::Restricted => {
                MicPermission::Denied
            }
            _ => MicPermission::Unknown,
        }
    }

    pub fn request(done: impl FnOnce(bool) + Send + 'static) {
        // SAFETY: as above.
        let Some(audio) = (unsafe { AVMediaTypeAudio }) else {
            return done(false);
        };
        let done = Mutex::new(Some(done));
        let handler = block2::RcBlock::new(move |granted: Bool| {
            let f = done.lock().ok().and_then(|mut d| d.take());
            if let Some(f) = f {
                f(granted.as_bool());
            }
        });
        // SAFETY: the system copies the block and calls it once, from any thread; everything it
        // owns is `Send`.
        unsafe {
            AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &handler);
        }
    }
}

#[cfg(all(test, not(target_os = "macos")))]
mod tests {
    use super::*;

    #[test]
    fn systems_that_do_not_ask_answer_yes() {
        assert_eq!(status(), MicPermission::Granted);
        let (tx, rx) = std::sync::mpsc::channel();
        request(move |ok| tx.send(ok).unwrap());
        assert!(rx.recv().unwrap());
    }
}
