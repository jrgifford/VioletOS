//! OS-backed, app-bound credential wrapping. A legacy runtime, denied caller,
//! locked screen or unavailable encrypted volume returns an error.
use std::{fs::OpenOptions, io, os::fd::AsRawFd};

pub const KEY_BYTES: usize = 32;
pub const SEALED_BYTES: usize = 165;
const SLOT_MAX: usize = 32;
const KEY_START: usize = 33;
const SEALED_START: usize = 65;
const FRAME_BYTES: usize = SEALED_START + SEALED_BYTES;
const WRAP: libc::c_ulong = 0x56b0;
const UNWRAP: libc::c_ulong = 0x56b1;
const MIGRATE: libc::c_ulong = 0x56b2;
const ACK_MIGRATION: libc::c_ulong = 0x56b3;

fn buffer(slot: &str) -> io::Result<[u8; FRAME_BYTES]> {
    if slot.is_empty() || slot.len() > SLOT_MAX
        || !slot.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    { return Err(io::Error::new(io::ErrorKind::InvalidInput,"credential vault slot")); }
    let mut frame = [0; FRAME_BYTES];
    frame[0] = slot.len() as u8;
    frame[1..1+slot.len()].copy_from_slice(slot.as_bytes());
    Ok(frame)
}
fn wipe(frame: &mut [u8]) {
    for byte in frame { unsafe { core::ptr::write_volatile(byte,0) } }
}
fn ioctl(command: libc::c_ulong, frame: &mut [u8; FRAME_BYTES]) -> io::Result<()> {
    let fd = OpenOptions::new().read(true).write(true).open("/dev/violet/sys")?;
    let result=unsafe { libc::ioctl(fd.as_raw_fd(), command as _, frame.as_mut_ptr()) };
    if result == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Seal a randomly generated DEK to this exact app and slot. Save only the
/// returned wrapper. An unavailable OS vault must be treated as a failure.
pub fn wrap(slot: &str, key: &[u8; KEY_BYTES]) -> io::Result<[u8; SEALED_BYTES]> {
    let mut frame=buffer(slot)?;
    frame[KEY_START..SEALED_START].copy_from_slice(key);
    let result=ioctl(WRAP,&mut frame).and_then(|_| {
        let valid = frame[..SEALED_START].iter().all(|b| *b == 0)
            && frame[SEALED_START..].starts_with(b"vss1.")
            && frame[SEALED_START+5..].iter().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
        if valid { Ok(frame[SEALED_START..].try_into().unwrap()) }
        else { Err(io::Error::new(io::ErrorKind::InvalidData,"invalid credential vault response")) }
    });
    wipe(&mut frame);
    result
}

/// Open a previously wrapped DEK. The caller must zero its returned key when
/// the store closes or the trusted screen locks.
pub fn unwrap(slot: &str, sealed: &[u8; SEALED_BYTES]) -> io::Result<[u8; KEY_BYTES]> {
    let mut frame=buffer(slot)?;
    frame[SEALED_START..].copy_from_slice(sealed);
    let result=ioctl(UNWRAP,&mut frame).and_then(|_| {
        let valid = frame[..KEY_START].iter().chain(frame[SEALED_START..].iter()).all(|b| *b == 0)
            && frame[KEY_START..SEALED_START].iter().any(|b| *b != 0);
        if valid { Ok(frame[KEY_START..SEALED_START].try_into().unwrap()) }
        else { Err(io::Error::new(io::ErrorKind::InvalidData,"invalid credential vault response")) }
    });
    wipe(&mut frame);
    result
}

/// Reseal a previous release's wrapper after a trusted installer-approved
/// upgrade. The OS chooses the previous and current executable bindings.
/// Persist this result transactionally, then acknowledge it.
pub fn migrate(slot: &str, previous: &[u8; SEALED_BYTES]) -> io::Result<[u8; SEALED_BYTES]> {
    let mut frame = buffer(slot)?;
    frame[SEALED_START..].copy_from_slice(previous);
    let result = ioctl(MIGRATE, &mut frame).and_then(|_| {
        let sealed = &frame[SEALED_START..];
        let valid = frame[..SEALED_START].iter().all(|b| *b == 0)
            && sealed.starts_with(b"vss1.")
            && sealed[5..].iter().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase());
        if valid { Ok(sealed.try_into().unwrap()) }
        else { Err(io::Error::new(io::ErrorKind::InvalidData, "invalid credential migration response")) }
    });
    wipe(&mut frame);
    result
}

/// Retire the old binding for this slot after the new wrapper's file and
/// parent directory have been durably synchronized. Retrying is idempotent.
pub fn acknowledge_migration(slot: &str, sealed: &[u8; SEALED_BYTES]) -> io::Result<()> {
    let mut frame = buffer(slot)?;
    frame[SEALED_START..].copy_from_slice(sealed);
    let result = ioctl(ACK_MIGRATION, &mut frame).and_then(|_| {
        if frame.iter().all(|b| *b == 0) { Ok(()) }
        else { Err(io::Error::new(io::ErrorKind::InvalidData, "invalid credential migration acknowledgment")) }
    });
    wipe(&mut frame);
    result
}

/// Complete migration for a declared slot with no wrapper. A missing wrapper
/// is an explicit app decision; only NotFound is accepted, and its directory
/// is synced before the old binding is retired. Retry after a restart.
pub fn acknowledge_absent_migration(slot: &str, path: &std::path::Path) -> io::Result<()> {
    let absent = || match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(_) => Err(io::Error::new(io::ErrorKind::AlreadyExists, "credential wrapper exists")),
    };
    absent()?;
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
    std::fs::File::open(parent)?.sync_all()?;
    absent()?;
    acknowledge_migration(slot, &[0; SEALED_BYTES])
}

/// Open or recover a protected slot. `persist` must replace or confirm the
/// wrapper durably (including its directory) even when the wrapper is already
/// current. The subsequent acknowledgement is idempotent after a restart.
/// Never return the key when either persistence or acknowledgement fails.
pub fn unwrap_or_migrate(
    slot: &str,
    sealed: &[u8; SEALED_BYTES],
    persist: impl FnOnce(&[u8; SEALED_BYTES]) -> io::Result<()>,
) -> io::Result<[u8; KEY_BYTES]> {
    complete_migration(sealed, |w| unwrap(slot, w), |w| migrate(slot, w), persist,
        |w| acknowledge_migration(slot, w))
}

fn complete_migration(
    sealed: &[u8; SEALED_BYTES],
    mut open: impl FnMut(&[u8; SEALED_BYTES]) -> io::Result<[u8; KEY_BYTES]>,
    migrate: impl FnOnce(&[u8; SEALED_BYTES]) -> io::Result<[u8; SEALED_BYTES]>,
    persist: impl FnOnce(&[u8; SEALED_BYTES]) -> io::Result<()>,
    acknowledge: impl FnOnce(&[u8; SEALED_BYTES]) -> io::Result<()>,
) -> io::Result<[u8; KEY_BYTES]> {
    let (wrapper, mut key) = match open(sealed) {
        Ok(key) => (*sealed, key),
        Err(_) => {
            let replacement = migrate(sealed)?;
            (replacement, open(&replacement)?)
        }
    };
    if let Err(error) = persist(&wrapper).and_then(|()| acknowledge(&wrapper)) {
        wipe(&mut key);
        return Err(error);
    }
    Ok(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn retry_acknowledges_the_durable_current_wrapper_after_restart() {
        let old = [1; SEALED_BYTES];
        let new = [2; SEALED_BYTES];
        let mut saved = old;
        let open = |w: &[u8; SEALED_BYTES]| if *w == new { Ok([7; KEY_BYTES]) } else { Err(io::Error::other("previous release")) };
        let first = complete_migration(&old, open, |_| Ok(new), |w| { saved = *w; Ok(()) }, |_| Err(io::Error::other("lost acknowledgement")));
        assert!(first.is_err());
        assert_eq!(saved, new);
        let second = complete_migration(&saved, open, |_| panic!("already current"), |w| { assert_eq!(*w, new); Ok(()) }, |w| { assert_eq!(*w, new); Ok(()) });
        assert_eq!(second.unwrap(), [7; KEY_BYTES]);
        let failed_persist = complete_migration(&old, open, |_| Ok(new), |_| Err(io::Error::other("sync failed")), |_| panic!("must not acknowledge"));
        assert!(failed_persist.is_err());
    }
    #[test]
    fn absent_ack_refuses_an_existing_wrapper_and_other_read_errors() {
        let file = std::env::temp_dir().join(format!("violet-credential-test-{}", std::process::id()));
        std::fs::write(&file, b"synthetic").unwrap();
        assert_eq!(acknowledge_absent_migration("account", &file).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        std::fs::remove_file(&file).unwrap();
        assert!(acknowledge_absent_migration("account", &file.join("missing")).is_err());
    }
}
