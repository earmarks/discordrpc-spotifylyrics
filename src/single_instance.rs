use std::time::Duration;

pub fn acquire(wait: Duration) -> bool {
    let deadline = std::time::Instant::now() + wait;
    loop {
        if platform::try_acquire() {
            return true;
        }
        if std::time::Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
mod platform {
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicIsize, Ordering};

    type HANDLE = *mut c_void;

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateMutexW(
            attributes: *mut c_void,
            initial_owner: i32,
            name: *const u16,
        ) -> HANDLE;
        fn GetLastError() -> u32;
        fn CloseHandle(handle: HANDLE) -> i32;
    }

    const ERROR_ALREADY_EXISTS: u32 = 183;
    const MUTEX_NAME: &str = "Local\\SpotifyLyricsRpcSingleInstance";

    static MUTEX_HANDLE: AtomicIsize = AtomicIsize::new(0);

    pub fn try_acquire() -> bool {
        let name: Vec<u16> = MUTEX_NAME.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr());
            if handle.is_null() {
                return true;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return false;
            }
            MUTEX_HANDLE.store(handle as isize, Ordering::Relaxed);
            true
        }
    }
}

#[cfg(unix)]
mod platform {
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    fn socket_path() -> PathBuf {
        let user = std::env::var("USER")
            .or_else(|_| std::env::var("USERNAME"))
            .unwrap_or_else(|_| "user".to_string());
        let name = format!("spotify-lyrics-rpc-{}.sock", user);
        if let Ok(runtime) = std::env::var("XDG_RUNTIME_DIR") {
            if !runtime.is_empty() {
                return PathBuf::from(runtime).join(name);
            }
        }
        std::env::temp_dir().join(name)
    }

    pub fn try_acquire() -> bool {
        let path = socket_path();
        match UnixListener::bind(&path) {
            Ok(listener) => {
                Box::leak(Box::new(listener));
                true
            }
            Err(_) => {
                if UnixStream::connect(&path).is_ok() {
                    return false;
                }
                let _ = std::fs::remove_file(&path);
                match UnixListener::bind(&path) {
                    Ok(listener) => {
                        Box::leak(Box::new(listener));
                        true
                    }
                    Err(_) => false,
                }
            }
        }
    }
}

#[cfg(not(any(windows, unix)))]
mod platform {
    pub fn try_acquire() -> bool {
        true
    }
}
