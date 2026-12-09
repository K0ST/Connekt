//! Cooperating receivers in one destination share a short directory lock while
//! acquiring an exact checkpoint key. The OS releases both locks on process exit.
use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const OWNER: &[u8] = b"Connekt checkpoint coordination v1\n";
const MAX_LEASES: usize = 64;

// Blocking checkpoint I/O can outlive its cancelled Tokio task. Cloning this
// handle into those workers keeps their key owned until the final I/O returns.
pub(crate) type CheckpointLease = Arc<Mutex<File>>;

fn busy() -> io::Error {
    io::Error::new(ErrorKind::WouldBlock, "checkpoint busy")
}

fn try_lock(file: &File) -> io::Result<()> {
    file.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => busy(),
        std::fs::TryLockError::Error(e) => io::Error::new(ErrorKind::ResourceBusy, e),
    })
}

/// Serialize directory selection and updates of the small lease registry.
/// Publish the complete owner marker so a concurrent process cannot mistake a
/// half-initialized marker for an application file and choose another registry.
pub(crate) fn directory_lock(destination: &Path) -> io::Result<File> {
    let deadline = Instant::now() + Duration::from_millis(250);
    for suffix in 0..64 {
        let path = destination.join(format!(".connekt-checkpoint-coordinator-{suffix}"));
        match fs::symlink_metadata(&path) {
            Ok(m) if !m.is_file() || m.len() != OWNER.len() as u64 => continue,
            Ok(_) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {
                let mut staged = tempfile::NamedTempFile::new_in(destination)?;
                staged.write_all(OWNER)?;
                match staged.persist_noclobber(&path) {
                    Ok(_) => {}
                    Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {}
                    Err(e) => return Err(e.error),
                }
            }
            Err(e) => return Err(e),
        }
        let mut file = OpenOptions::new().read(true).write(true).open(&path)?;
        loop {
            match try_lock(&file) {
                Ok(()) => break,
                Err(e) if e.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(e) => return Err(e),
            }
        }
        let mut contents = [0; OWNER.len()];
        file.read_exact(&mut contents)?;
        if contents == OWNER {
            return Ok(file);
        }
    }
    Err(ErrorKind::AlreadyExists.into())
}

pub(crate) fn acquire(owned: &Path, key: &str) -> io::Result<CheckpointLease> {
    debug_assert!(key.len() == 24 && key.bytes().all(|b| b.is_ascii_hexdigit()));
    let _directory = directory_lock(owned.parent().ok_or(ErrorKind::InvalidInput)?)?;
    let registry = owned.join("leases-v1");
    match fs::create_dir(&registry) {
        Ok(()) => {}
        Err(e)
            if e.kind() == ErrorKind::AlreadyExists
                && fs::symlink_metadata(&registry)?.is_dir() => {}
        Err(e) => return Err(e),
    }
    let requested = registry.join(key);
    let mut occupied = 0;
    for entry in fs::read_dir(&registry)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else { continue };
        if name.len() != 24
            || !name.bytes().all(|b| b.is_ascii_hexdigit())
            || !entry.file_type()?.is_file()
        {
            continue;
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(entry.path())?;
        if name == key {
            try_lock(&file)?;
            return Ok(Arc::new(Mutex::new(file)));
        }
        match try_lock(&file) {
            Ok(()) => {
                // No new acquirer can enter while the directory lock is held.
                drop(file);
                fs::remove_file(entry.path())?;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => occupied += 1,
            Err(e) => return Err(e),
        }
    }
    if occupied >= MAX_LEASES {
        return Err(busy());
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(requested)?;
    try_lock(&file)?;
    Ok(Arc::new(Mutex::new(file)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn registry_stays_bounded_across_live_and_abandoned_keys() {
        let dest = tempfile::tempdir().unwrap();
        let occupied = dest.path().join(".connekt-checkpoint-coordinator-0");
        fs::write(&occupied, vec![b'z'; OWNER.len()]).unwrap();
        let dir = super::super::multipath::resume_directory(dest.path()).unwrap();
        let mut leases = Vec::new();
        for i in 0..MAX_LEASES {
            leases.push(acquire(&dir, &format!("{i:024x}")).unwrap());
        }
        assert_eq!(
            acquire(&dir, &format!("{:024x}", MAX_LEASES))
                .unwrap_err()
                .kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(
            fs::read_dir(dir.join("leases-v1")).unwrap().count(),
            MAX_LEASES
        );
        leases.clear();
        for i in 0..2 * MAX_LEASES {
            drop(acquire(&dir, &format!("{i:024x}")).unwrap());
        }
        assert_eq!(fs::read_dir(dir.join("leases-v1")).unwrap().count(), 1);
        assert_eq!(fs::read(&occupied).unwrap(), vec![b'z'; OWNER.len()]);
    }
}
