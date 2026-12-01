//! Read a remote jar's mod metadata without downloading all of it: a zip keeps its table of contents at the end, so
//! HTTP range requests fetch the directory and the few small files `fit` needs (usually under 200 KB of a 5 MB jar).
//! Used by the install check Browse runs on every result; nothing read here is ever installed.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};

const BLOCK: u64 = 64 * 1024;
/// A server that ignores ranges sends the whole file; past this it isn't worth it for a check.
const WHOLE_CAP: u64 = 256 << 20;

enum Body {
    Ranged { agent: ureq::Agent, url: String, len: u64, blocks: HashMap<u64, Vec<u8>> },
    Whole(Vec<u8>),
}

pub struct RemoteFile {
    body: Body,
    pos: u64,
    /// The first transport error: reads then fail, and `error()` tells the caller it was the network, not the jar.
    err: Option<String>,
}

impl RemoteFile {
    pub fn open(agent: &ureq::Agent, url: &str) -> Result<Self, String> {
        let r = agent.get(url).set("Range", &format!("bytes=0-{}", BLOCK - 1)).call().map_err(|e| format!("download: {e}"))?;
        let total = r.header("Content-Range").and_then(|c| c.rsplit('/').next()).and_then(|n| n.trim().parse::<u64>().ok());
        let mut first = Vec::new();
        if r.status() == 206 {
            if let Some(len) = total {
                r.into_reader().take(BLOCK).read_to_end(&mut first).map_err(|e| format!("download: {e}"))?;
                let mut blocks = HashMap::new();
                blocks.insert(0, first);
                return Ok(RemoteFile { body: Body::Ranged { agent: agent.clone(), url: url.into(), len, blocks }, pos: 0, err: None });
            }
        }
        r.into_reader().take(WHOLE_CAP).read_to_end(&mut first).map_err(|e| format!("download: {e}"))?;
        Ok(RemoteFile { body: Body::Whole(first), pos: 0, err: None })
    }

    pub fn error(&self) -> Option<&str> { self.err.as_deref() }

    fn len(&self) -> u64 {
        match &self.body { Body::Ranged { len, .. } => *len, Body::Whole(b) => b.len() as u64 }
    }
}

impl Read for RemoteFile {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let pos = self.pos;
        if pos >= self.len() || buf.is_empty() { return Ok(0) }
        let n = match &mut self.body {
            Body::Whole(b) => { let s = &b[pos as usize..]; let n = s.len().min(buf.len()); buf[..n].copy_from_slice(&s[..n]); n }
            Body::Ranged { agent, url, len, blocks } => {
                let i = pos / BLOCK;
                if !blocks.contains_key(&i) {
                    let start = i * BLOCK;
                    let end = (start + BLOCK).min(*len) - 1;
                    let got = agent.get(url).set("Range", &format!("bytes={start}-{end}")).call()
                        .map_err(|e| format!("download: {e}"))
                        .and_then(|r| if r.status() == 206 { Ok(r) } else { Err(format!("download: range refused ({})", r.status())) })
                        .and_then(|r| { let mut b = Vec::new(); r.into_reader().take(BLOCK).read_to_end(&mut b).map(|_| b).map_err(|e| format!("download: {e}")) })
                        .and_then(|b| if b.len() as u64 == end - start + 1 { Ok(b) } else { Err("download: short range".to_string()) });
                    match got {
                        Ok(b) => { blocks.insert(i, b); }
                        Err(e) => {
                            self.err.get_or_insert(e.clone());
                            return Err(std::io::Error::other(e));
                        }
                    }
                }
                let b = &blocks[&i];
                let off = (pos - i * BLOCK) as usize;
                let n = (b.len() - off).min(buf.len());
                buf[..n].copy_from_slice(&b[off..off + n]);
                n
            }
        };
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for RemoteFile {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let len = self.len() as i128;
        let p = match to {
            SeekFrom::Start(n) => n as i128,
            SeekFrom::End(n) => len + n as i128,
            SeekFrom::Current(n) => self.pos as i128 + n as i128,
        };
        if p < 0 { return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before start")) }
        self.pos = p as u64;
        Ok(self.pos)
    }
}

/// The jar's metadata as `fit::read_bundle` reads it. `Err` only for the network; `Ok(None)` = not a mod jar.
pub fn meta(agent: &ureq::Agent, url: &str) -> Result<Option<crate::fit::Meta>, String> {
    let mut f = RemoteFile::open(agent, url)?;
    let m = crate::fit::read_bundle_from(&mut f);
    match f.error() {
        Some(e) => Err(e.to_string()),
        None => Ok(m),
    }
}
