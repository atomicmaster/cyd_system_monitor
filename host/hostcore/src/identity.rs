// SPDX-License-Identifier: GPL-3.0-only

//! The Host's persistent Pairing Identity and the one device it is paired
//! with. Confirmation data, not secrets: a plain file in the user's home.

use std::fs;
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const FILE: &str = "identity";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub host: [u8; 16],
    pub device: Option<[u8; 16]>,
}

pub fn random_bytes<const N: usize>() -> io::Result<[u8; N]> {
    let mut bytes = [0u8; N];
    fs::File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes)
}

/// The Host's state directory: `$CYD_HOME`, else `~/.cyd-host`.
pub fn state_dir() -> PathBuf {
    std::env::var_os("CYD_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cyd-host")))
        .unwrap_or_else(|| PathBuf::from(".cyd-host"))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex(text: &str) -> Option<[u8; 16]> {
    if text.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = u8::from_str_radix(text.get(2 * i..2 * i + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Why a file is not a pairing identity.
fn parse(text: &str) -> Result<Identity, &'static str> {
    let mut host = None;
    let mut device = None;
    for line in text.lines() {
        match line.split_once('=') {
            Some(("host", value)) => {
                host = Some(unhex(value.trim()).ok_or("the host line is not 32 hex digits")?);
            }
            Some(("device", value)) => {
                device = Some(unhex(value.trim()).ok_or("the device line is not 32 hex digits")?);
            }
            _ => {}
        }
    }
    Ok(Identity {
        host: host.ok_or("there is no host line")?,
        device,
    })
}

/// Loads the identity from the default state directory, creating a fresh
/// Host identity on first use.
pub fn load_or_create() -> io::Result<Identity> {
    load_or_create_in(&state_dir())
}

pub fn save(identity: &Identity) -> io::Result<()> {
    save_in(&state_dir(), identity)
}

/// Loads the identity in `dir`. A new Host identity is created only when the
/// file does not exist: a file that cannot be read or understood is an error
/// that names it, because replacing it would silently make this Mac a
/// stranger to the display it is paired with.
pub fn load_or_create_in(dir: &Path) -> io::Result<Identity> {
    let path = dir.join(FILE);
    match fs::read_to_string(&path) {
        Ok(text) => parse(&text).map_err(|why| {
            io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "the pairing identity file {} is damaged ({why}); fix it, or move it away \
                     to start with a new identity (the display must then be paired again)",
                    path.display()
                ),
            )
        }),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let identity = Identity {
                host: random_bytes()?,
                device: None,
            };
            match create_in(dir, &identity) {
                Ok(()) => Ok(identity),
                // Another process created it first: theirs stands.
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => load_or_create_in(dir),
                Err(e) => Err(e),
            }
        }
        Err(e) => Err(io::Error::new(
            e.kind(),
            format!(
                "cannot read the pairing identity file {}: {e}; check that it is a readable \
                 file you own, or move it away to start with a new identity (the display \
                 must then be paired again)",
                path.display()
            ),
        )),
    }
}

fn contents(identity: &Identity) -> String {
    let mut text = format!("host={}\n", hex(&identity.host));
    if let Some(device) = identity.device {
        text.push_str(&format!("device={}\n", hex(&device)));
    }
    text
}

/// A new private file in `dir`, written and synced, ready to be put in place.
fn write_temporary(dir: &Path, identity: &Identity) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let temporary = dir.join(format!(".{FILE}.{}.{nanos}.tmp", std::process::id()));
    let result = (|| {
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&temporary)?;
        file.write_all(contents(identity).as_bytes())?;
        file.sync_all()
    })();
    match result {
        Ok(()) => Ok(temporary),
        Err(e) => {
            let _ = fs::remove_file(&temporary);
            Err(e)
        }
    }
}

/// Makes a rename durable (best effort: the file itself is already synced).
fn sync_dir(dir: &Path) {
    if let Ok(handle) = fs::File::open(dir) {
        let _ = handle.sync_all();
    }
}

/// Puts a first identity in place only if no file is there yet, so two
/// processes starting together cannot replace each other's.
fn create_in(dir: &Path, identity: &Identity) -> io::Result<()> {
    let temporary = write_temporary(dir, identity)?;
    let linked = fs::hard_link(&temporary, dir.join(FILE));
    let _ = fs::remove_file(&temporary);
    match linked {
        Ok(()) => {
            sync_dir(dir);
            Ok(())
        }
        Err(e) => Err(e),
    }
}

/// Saves through a temporary file in the same directory, synced, then renamed
/// over the old one: a crash leaves the old identity or the new one, never a
/// torn file.
pub fn save_in(dir: &Path, identity: &Identity) -> io::Result<()> {
    let temporary = write_temporary(dir, identity)?;
    if let Err(e) = fs::rename(&temporary, dir.join(FILE)) {
        let _ = fs::remove_file(&temporary);
        return Err(e);
    }
    sync_dir(dir);
    Ok(())
}

/// The first four bytes of a Pairing Identity as hex: enough for the Operator
/// to tell displays apart, never the whole identity.
pub fn short_form(identity: &[u8; 16]) -> String {
    hex(&identity[..4])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cyd-id-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn only_a_missing_file_means_first_use_and_the_new_identity_is_private() {
        let dir = temp("first").join("state");
        let created = load_or_create_in(&dir).unwrap();
        assert_eq!(created.device, None);
        assert_eq!(load_or_create_in(&dir).unwrap(), created, "it is kept");
        assert_eq!(
            fs::metadata(dir.join("identity"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        assert_eq!(files(&dir), ["identity"], "no temp file is left behind");
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn a_first_identity_never_replaces_one_that_appeared_meanwhile() {
        let dir = temp("race");
        let theirs = Identity {
            host: [3; 16],
            device: Some([4; 16]),
        };
        save_in(&dir, &theirs).unwrap();
        let ours = Identity {
            host: [5; 16],
            device: None,
        };
        let error = create_in(&dir, &ours).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(load_or_create_in(&dir).unwrap(), theirs);
        assert_eq!(files(&dir), ["identity"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_existing_valid_identity_still_loads_unchanged() {
        let dir = temp("valid");
        let text = format!("host={}\ndevice={}\n", hex(&[0xA5; 16]), hex(&[0x5A; 16]));
        fs::write(dir.join("identity"), &text).unwrap();
        let loaded = load_or_create_in(&dir).unwrap();
        assert_eq!(loaded.host, [0xA5; 16]);
        assert_eq!(loaded.device, Some([0x5A; 16]));
        assert_eq!(fs::read_to_string(dir.join("identity")).unwrap(), text);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_or_unreadable_identity_is_an_error_never_a_silent_new_one() {
        let dir = temp("damaged");
        let path = dir.join("identity");
        let good = format!("host={}\ndevice={}\n", hex(&[1; 16]), hex(&[2; 16]));
        for damaged in [
            "".to_string(),
            "host=zz\n".to_string(),
            "device=0102\n".to_string(),
            "garbage".to_string(),
            // A good host with a bad device line must not quietly become
            // "not paired".
            format!("host={}\ndevice=nothex\n", hex(&[1; 16])),
            good[..good.len() - 20].to_string(),
        ] {
            fs::write(&path, &damaged).unwrap();
            let error = load_or_create_in(&dir).unwrap_err();
            let message = error.to_string();
            assert!(
                message.contains(&path.display().to_string()),
                "names the file: {message}"
            );
            assert!(
                message.contains("move it away") || message.contains("fix"),
                "says what to do: {message}"
            );
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                damaged,
                "left untouched"
            );
        }
        // Unreadable (here: not a file at all).
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        let error = load_or_create_in(&dir).unwrap_err();
        assert!(error.to_string().contains(&path.display().to_string()));
        assert!(path.is_dir(), "left untouched");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_replaces_the_file_whole_and_leaves_no_temporary_behind() {
        let dir = temp("save");
        let mut identity = Identity {
            host: [7; 16],
            device: None,
        };
        save_in(&dir, &identity).unwrap();
        identity.device = Some([8; 16]);
        save_in(&dir, &identity).unwrap();
        assert_eq!(load_or_create_in(&dir).unwrap(), identity);
        assert_eq!(files(&dir), ["identity"]);
        assert_eq!(
            fs::metadata(dir.join("identity"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
        // A failed save changes nothing: here the directory cannot be made.
        let blocked = dir.join("identity").join("sub");
        assert!(save_in(&blocked, &identity).is_err());
        assert_eq!(load_or_create_in(&dir).unwrap(), identity);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn identity_round_trips_through_text() {
        let original = Identity {
            host: [0xA5; 16],
            device: Some([0x5A; 16]),
        };
        let mut text = format!("host={}\n", hex(&original.host));
        text.push_str(&format!("device={}\n", hex(&original.device.unwrap())));
        assert_eq!(parse(&text), Ok(original.clone()));
        assert!(parse("host=zz\n").is_err());
        assert!(parse("device=00\n").is_err());
        assert_eq!(short_form(&original.host), "a5a5a5a5");
    }
}
