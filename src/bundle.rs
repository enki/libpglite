//! Resolution of the inseparable runtime bundle.  Paths locate versioned
//! executables; they never identify a generation or authorize a transition.

#![allow(dead_code)]

use std::env;
use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const BROKER: &str = "libpglite-native-broker";
const SUPERVISOR: &str = "libpglite-native-generation-supervisor";
const WORKER: &str = "libpglite-native-worker";

#[derive(Debug, Clone)]
pub struct RuntimeBundle {
    directory: PathBuf,
}

impl RuntimeBundle {
    pub fn resolve() -> io::Result<Self> {
        let mut candidates = Vec::new();
        if let Some(private_test_override) = env::var_os("LIBPGLITE_NATIVE_BUNDLE_DIR") {
            candidates.push(PathBuf::from(private_test_override));
        }
        if let Ok(executable) = env::current_exe()
            && let Some(parent) = executable.parent()
        {
            candidates.push(parent.to_path_buf());
            if parent.file_name().is_some_and(|name| name == "deps") {
                if let Some(ancestor) = parent.parent() {
                    candidates.push(ancestor.to_path_buf());
                }
            } else {
                candidates.push(parent.join("deps"));
            }
        }
        if let Some(library) = current_library_path()
            && let Some(parent) = library.parent()
        {
            candidates.push(parent.to_path_buf());
        }
        candidates.dedup();
        for candidate in candidates {
            let directory = fs::canonicalize(&candidate).unwrap_or(candidate);
            let bundle = Self { directory };
            if bundle.locate(BROKER).is_ok() {
                return Ok(bundle);
            }
        }
        Err(io::Error::new(
            io::ErrorKind::NotFound,
            "complete libpglite native runtime bundle is unavailable",
        ))
    }

    pub fn broker(&self) -> io::Result<PathBuf> {
        self.locate(BROKER)
    }
    pub fn supervisor(&self) -> io::Result<PathBuf> {
        self.locate(SUPERVISOR)
    }
    pub fn worker(&self) -> io::Result<PathBuf> {
        self.locate(WORKER)
    }

    fn locate(&self, exact: &str) -> io::Result<PathBuf> {
        let direct = self.directory.join(exact);
        if executable(&direct) {
            return Ok(direct);
        }
        let deps = if self
            .directory
            .file_name()
            .is_some_and(|name| name == "deps")
        {
            self.directory.clone()
        } else {
            self.directory.join("deps")
        };
        let mut matches = Vec::new();
        if let Ok(entries) = fs::read_dir(deps) {
            for entry in entries.flatten() {
                let path = entry.path();
                let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                    continue;
                };
                if (name == exact
                    || name
                        .strip_prefix(exact)
                        .is_some_and(|suffix| suffix.starts_with('-')))
                    && executable(&path)
                {
                    matches.push(path);
                }
            }
        }
        matches.sort();
        matches.dedup();
        match matches.as_slice() {
            [only] => Ok(only.clone()),
            _ => Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!("bundle executable {exact} is absent or ambiguous"),
            )),
        }
    }
}

fn executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

fn current_library_path() -> Option<PathBuf> {
    let mut info = std::mem::MaybeUninit::<libc::Dl_info>::zeroed();
    let address = current_library_path as *const () as *const libc::c_void;
    if unsafe { libc::dladdr(address, info.as_mut_ptr()) } == 0 {
        return None;
    }
    let info = unsafe { info.assume_init() };
    if info.dli_fname.is_null() {
        return None;
    }
    let bytes = unsafe { std::ffi::CStr::from_ptr(info.dli_fname) }.to_bytes();
    Some(PathBuf::from(unsafe {
        std::ffi::OsStr::from_encoded_bytes_unchecked(bytes)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn canonical_and_symlinked_bundle_layouts_resolve_exact_binary() {
        let root = tempfile::tempdir().unwrap();
        let real = root.path().join("real");
        fs::create_dir(&real).unwrap();
        let broker = real.join(BROKER);
        fs::write(&broker, b"bundle").unwrap();
        let mut permissions = fs::metadata(&broker).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&broker, permissions).unwrap();
        let linked = root.path().join("linked");
        symlink(&real, &linked).unwrap();
        let bundle = RuntimeBundle {
            directory: fs::canonicalize(linked).unwrap(),
        };
        assert_eq!(bundle.broker().unwrap(), broker);
    }
}
