//! JSON Lines reading and writing.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::fmt;
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::Path;

/// A read error with its 1-based line number.
#[derive(Debug)]
pub enum CorpusError {
    Io(io::Error),
    Parse { line: usize, message: String },
}

impl fmt::Display for CorpusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CorpusError::Io(e) => write!(f, "I/O error: {e}"),
            CorpusError::Parse { line, message } => write!(f, "line {line}: {message}"),
        }
    }
}

impl std::error::Error for CorpusError {}

impl From<io::Error> for CorpusError {
    fn from(e: io::Error) -> Self {
        CorpusError::Io(e)
    }
}

/// Parse one line.
pub fn parse_line<T: DeserializeOwned>(line: &str) -> Result<T, serde_json::Error> {
    serde_json::from_str(line)
}

/// Serialise one record as a line, without the trailing newline.
pub fn to_line<T: Serialize>(rec: &T) -> String {
    serde_json::to_string(rec).expect("corpus records always serialise")
}

/// Iterate over the records of a JSON Lines stream. Blank lines are skipped.
pub fn read_records<T: DeserializeOwned, R: BufRead>(
    r: R,
) -> impl Iterator<Item = Result<T, CorpusError>> {
    r.lines().enumerate().filter_map(|(i, line)| match line {
        Err(e) => Some(Err(CorpusError::Io(e))),
        Ok(l) if l.trim().is_empty() => None,
        Ok(l) => Some(parse_line::<T>(&l).map_err(|e| CorpusError::Parse {
            line: i + 1,
            message: e.to_string(),
        })),
    })
}

/// Read a whole JSON Lines file.
pub fn read_file<T: DeserializeOwned>(path: impl AsRef<Path>) -> Result<Vec<T>, CorpusError> {
    let f = File::open(path)?;
    read_records(BufReader::with_capacity(1 << 20, f)).collect()
}

/// Buffered JSON Lines writer.
pub struct JsonlWriter<W: Write> {
    out: W,
    lines: u64,
    bytes: u64,
}

impl<W: Write> JsonlWriter<W> {
    pub fn new(out: W) -> Self {
        JsonlWriter {
            out,
            lines: 0,
            bytes: 0,
        }
    }

    pub fn write<T: Serialize>(&mut self, rec: &T) -> io::Result<()> {
        let mut buf = serde_json::to_vec(rec).map_err(io::Error::other)?;
        buf.push(b'\n');
        self.out.write_all(&buf)?;
        self.lines += 1;
        self.bytes += buf.len() as u64;
        Ok(())
    }

    pub fn lines(&self) -> u64 {
        self.lines
    }

    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }

    pub fn into_inner(self) -> W {
        self.out
    }
}

impl JsonlWriter<BufWriter<File>> {
    pub fn create(path: impl AsRef<Path>) -> io::Result<Self> {
        Ok(JsonlWriter::new(BufWriter::with_capacity(
            1 << 20,
            File::create(path)?,
        )))
    }
}
