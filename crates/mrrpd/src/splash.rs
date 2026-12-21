//! The boot splash's last pictures, opened for the login screen, which is
//! not root and may not open them itself (docs/design/handoff.md, "From the
//! boot splash"). Only Mlem leaves them; with Plymouth there are none.
//!
//! The files themselves go to the login screen, open for reading: nothing
//! is copied, and Mlem may delete them at `quit` while they are being read.

use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

use mrrp_core::message::ToGreeter;
use mrrp_core::splash::{self, FOLDER, RECORD, RECORD_LIMIT};
use mrrp_sys::log;

/// Each frame, and the message that goes with its file. Nothing if there is
/// no record, or if anybody but root could have written it.
pub fn frames() -> Vec<(ToGreeter, File)> {
    let folder = Path::new(FOLDER);
    match fs::symlink_metadata(folder) {
        Ok(meta) if is_root_s(&meta) && meta.is_dir() => {}
        Ok(_) => {
            log!("{FOLDER} is not root's alone: its pictures are not used");
            return Vec::new();
        }
        Err(_) => return Vec::new(),
    }
    let record = match read_record(&folder.join(RECORD)) {
        Ok(Some(record)) => record,
        Ok(None) => return Vec::new(),
        Err(e) => {
            log!("the boot splash's record: {e}");
            return Vec::new();
        }
    };
    let mut frames = Vec::new();
    for frame in splash::frames(&record) {
        let path = folder.join(&frame.file);
        let opened = File::open(&path).and_then(|file| {
            let meta = file.metadata()?;
            if !meta.is_file() || !is_root_s(&meta) || meta.len() != frame.file_len() {
                return Err(io::Error::other(format!("not {} bytes of root's", frame.file_len())));
            }
            Ok(file)
        });
        match opened {
            Ok(file) => {
                let message = ToGreeter::Splash { output: frame.output, width: frame.width, height: frame.height };
                frames.push((message, file));
            }
            Err(e) => log!("{}: {e}", path.display()),
        }
    }
    frames
}

/// None if there is none: the splash is not Mlem, or keeps no record.
fn read_record(path: &Path) -> io::Result<Option<String>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let meta = file.metadata()?;
    if !meta.is_file() || !is_root_s(&meta) {
        return Err(io::Error::other("it is not root's"));
    }
    let mut text = String::new();
    file.take(RECORD_LIMIT).read_to_string(&mut text)?;
    Ok(Some(text))
}

/// Root's, and nobody else may write it.
fn is_root_s(meta: &fs::Metadata) -> bool {
    meta.uid() == 0 && meta.mode() & 0o022 == 0
}
