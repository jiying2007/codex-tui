//! Match held exclusive FLOCK device/inode identities, not lock file existence.
use super::*;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;

const MAX_LOCK_TABLE_BYTES: u64 = 1024 * 1024;
const MAX_DIRECTORY_ENTRIES: usize = 8192;
type Identity = (u64, u64, u64);

fn parse_held_writers(input: &str) -> BTreeSet<Identity> {
    input
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            fields.next()?;
            if fields.next()? != "FLOCK"
                || fields.next()? != "ADVISORY"
                || fields.next()? != "WRITE"
            {
                return None;
            }
            let pid = fields.next()?.parse::<i64>().ok()?;
            if pid <= 0 {
                return None;
            }
            let mut identity = fields.next()?.split(':');
            let major = u64::from_str_radix(identity.next()?, 16).ok()?;
            let minor = u64::from_str_radix(identity.next()?, 16).ok()?;
            let inode = identity.next()?.parse::<u64>().ok()?;
            identity.next().is_none().then_some((major, minor, inode))
        })
        .collect()
}

fn file_identity(metadata: &fs::Metadata) -> Identity {
    // Linux dev_t encoding (major/minor are split across the low/high words).
    let dev = metadata.dev();
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & 0xfffff000);
    let minor = (dev & 0xff) | ((dev >> 12) & 0xffffff00);
    (major, minor, metadata.ino())
}

fn thread_id(name: &str) -> Option<&str> {
    let id = name.strip_suffix(".lock")?;
    if id.len() != 36
        || !id.bytes().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
    {
        return None;
    }
    Some(id)
}

pub(super) fn scan(home: &Path) -> Result<BTreeSet<String>> {
    let mut table = String::new();
    File::open("/proc/locks")?
        .take(MAX_LOCK_TABLE_BYTES + 1)
        .read_to_string(&mut table)?;
    anyhow::ensure!(
        table.len() as u64 <= MAX_LOCK_TABLE_BYTES,
        "local kernel lock observation exceeded its byte limit"
    );
    let held = parse_held_writers(&table);
    let directory = home.join("thread-writer-locks");
    let entries = match fs::read_dir(directory) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(BTreeSet::new());
        }
        Err(error) => return Err(error.into()),
    };
    let mut ids = BTreeSet::new();
    for (index, entry) in entries.enumerate() {
        anyhow::ensure!(
            index < MAX_DIRECTORY_ENTRIES,
            "local writer directory observation exceeded its entry limit"
        );
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(thread_id) else {
            continue;
        };
        let metadata = match fs::symlink_metadata(entry.path()) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        };
        if metadata.is_file() && held.contains(&file_identity(&metadata)) {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_rejects_waiters_shared_locks_and_wrong_lock_kinds() {
        let input = "1: FLOCK ADVISORY WRITE 20 08:01:123 0 EOF\n                     2: -> FLOCK ADVISORY WRITE 21 08:01:124 0 EOF\n                     3: FLOCK ADVISORY READ 22 08:01:125 0 EOF\n                     4: POSIX ADVISORY WRITE 23 08:01:126 0 EOF\n";
        assert_eq!(parse_held_writers(input), BTreeSet::from([(8, 1, 123)]));
    }

    #[test]
    fn real_kernel_lock_not_stale_file_is_the_observation() {
        let root = tempfile::tempdir().unwrap();
        let directory = root.path().join("thread-writer-locks");
        fs::create_dir(&directory).unwrap();
        let live = "01a231af-85e0-7d43-a76b-3d7780029a62";
        let stale = "01a231af-85e0-7d43-a76b-3d7780029a63";
        let writer = File::create(directory.join(format!("{live}.lock"))).unwrap();
        File::create(directory.join(format!("{stale}.lock"))).unwrap();
        writer.try_lock().unwrap();
        assert_eq!(
            scan(root.path()).unwrap(),
            BTreeSet::from([live.to_owned()])
        );
        drop(writer);
        assert!(scan(root.path()).unwrap().is_empty());
        assert!(directory.join(format!("{live}.lock")).exists());
    }
}
