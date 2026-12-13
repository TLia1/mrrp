//! A writer for the `newc` cpio format, which the Linux kernel unpacks as
//! an initramfs. Just enough for the test VM: directories, regular
//! files and device nodes, all owned by root, with a fixed timestamp so the
//! output is reproducible.

const MAGIC: &str = "070701";

const S_IFDIR: u32 = 0o040_000;
const S_IFREG: u32 = 0o100_000;
const S_IFCHR: u32 = 0o020_000;

#[derive(Debug, Default)]
pub struct Cpio {
    buf: Vec<u8>,
    next_ino: u32,
}

impl Cpio {
    pub fn new() -> Self {
        Self { buf: Vec::new(), next_ino: 1 }
    }

    /// A directory, mode 0755. `path` is relative to the root (`dev`, not `/dev`).
    pub fn dir(mut self, path: &str) -> Self {
        self.entry(path, S_IFDIR | 0o755, 2, (0, 0), &[]);
        self
    }

    /// A regular file with the given permission bits.
    pub fn file(mut self, path: &str, perm: u32, data: &[u8]) -> Self {
        self.entry(path, S_IFREG | (perm & 0o7777), 1, (0, 0), data);
        self
    }

    /// A character device node, such as `dev/console` (5, 1).
    pub fn char_dev(mut self, path: &str, perm: u32, major: u32, minor: u32) -> Self {
        self.entry(path, S_IFCHR | (perm & 0o7777), 1, (major, minor), &[]);
        self
    }

    /// The archive, closed with the `TRAILER!!!` entry.
    pub fn finish(mut self) -> Vec<u8> {
        self.next_ino = 0;
        self.entry("TRAILER!!!", 0, 1, (0, 0), &[]);
        self.buf
    }

    fn entry(&mut self, name: &str, mode: u32, nlink: u32, rdev: (u32, u32), data: &[u8]) {
        let ino = self.next_ino;
        self.next_ino += 1;
        let size = u32::try_from(data.len()).expect("cpio entries are under 4 GiB");
        let name_size = u32::try_from(name.len() + 1).expect("short name");
        // ino mode uid gid nlink mtime filesize devmajor devminor rdevmajor rdevminor namesize check
        let fields = [ino, mode, 0, 0, nlink, 0, size, 0, 0, rdev.0, rdev.1, name_size, 0];
        self.buf.extend_from_slice(MAGIC.as_bytes());
        for field in fields {
            self.buf.extend_from_slice(format!("{field:08X}").as_bytes());
        }
        self.buf.extend_from_slice(name.as_bytes());
        self.buf.push(0);
        self.pad();
        self.buf.extend_from_slice(data);
        self.pad();
    }

    /// Header + name and data each end on a 4-byte boundary.
    fn pad(&mut self) {
        let len = self.buf.len().next_multiple_of(4);
        self.buf.resize(len, 0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `(name, mode, rdev, data)` of one entry.
    type Parsed = (String, u32, (u32, u32), Vec<u8>);

    /// Reads back each entry before the trailer.
    fn parse(mut buf: &[u8]) -> Vec<Parsed> {
        let mut out = Vec::new();
        let mut offset = 0;
        loop {
            assert_eq!(offset % 4, 0, "entry not aligned");
            assert_eq!(&buf[..6], MAGIC.as_bytes());
            let field =
                |i: usize| u32::from_str_radix(std::str::from_utf8(&buf[6 + 8 * i..14 + 8 * i]).unwrap(), 16).unwrap();
            let (mode, size, rdev, name_size) =
                (field(1), field(6) as usize, (field(9), field(10)), field(11) as usize);
            let name = std::str::from_utf8(&buf[110..110 + name_size - 1]).unwrap().to_owned();
            assert_eq!(buf[110 + name_size - 1], 0);
            let data_start = (110 + name_size).next_multiple_of(4);
            let next = (data_start + size).next_multiple_of(4);
            if name == "TRAILER!!!" {
                assert_eq!(next, buf.len());
                return out;
            }
            out.push((name, mode, rdev, buf[data_start..data_start + size].to_vec()));
            buf = &buf[next..];
            offset += next;
        }
    }

    #[test]
    fn round_trips() {
        let archive = Cpio::new()
            .dir("dev")
            .char_dev("dev/console", 0o600, 5, 1)
            .file("init", 0o755, b"#!hello")
            .file("a/b", 0o644, b"")
            .finish();
        let entries = parse(&archive);
        assert_eq!(entries.len(), 4);
        assert_eq!(entries[0], ("dev".into(), 0o040_755, (0, 0), vec![]));
        assert_eq!(entries[1], ("dev/console".into(), 0o020_600, (5, 1), vec![]));
        assert_eq!(entries[2], ("init".into(), 0o100_755, (0, 0), b"#!hello".to_vec()));
        assert_eq!(entries[3], ("a/b".into(), 0o100_644, (0, 0), vec![]));
    }

    #[test]
    fn empty_archive_is_just_the_trailer() {
        assert!(parse(&Cpio::new().finish()).is_empty());
    }
}
