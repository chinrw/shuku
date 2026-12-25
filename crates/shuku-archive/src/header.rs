use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

use flate2::{Decompress, FlushDecompress, Status};

use crate::{TrackIo, corrupt};

const PREFIX_CAP: usize = 16 * 1024;

/// 避免 `BufReader::read` 在内部块边界返回短读导致 `imagesize` 误判（如偏移 4095 处的 JXL 容器）。
pub(crate) struct FullBufReader<R>(BufReader<R>);

impl<R: Read> FullBufReader<R> {
    pub(crate) fn new(r: R) -> Self {
        Self(BufReader::with_capacity(crate::HEADER_BUF_LEN, r))
    }
}

impl<R: Read> Read for FullBufReader<R> {
    fn read(&mut self, mut dst: &mut [u8]) -> io::Result<usize> {
        let mut total = 0;
        while !dst.is_empty() {
            let src = match self.0.fill_buf() {
                Ok([]) => break,
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            let n = src.len().min(dst.len());
            dst[..n].copy_from_slice(&src[..n]);
            self.0.consume(n);
            dst = &mut dst[n..];
            total += n;
        }
        Ok(total)
    }
}

impl<R: Read> BufRead for FullBufReader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.0.fill_buf()
    }
    fn consume(&mut self, amt: usize) {
        self.0.consume(amt);
    }
}

impl<R: Seek> Seek for FullBufReader<R> {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.0.seek(pos)
    }
}

#[derive(Debug)]
pub(crate) enum DeflateProbe {
    Done(std::result::Result<(u32, u32), String>, bool),
    NeedJpegRescan(String),
}

/// 定长缓冲分块解压：仅缓存前 16 KiB 前缀供头部回看，超出部分复用 4 KiB 滑窗（O(1) 内存）。
struct DeflateHeaderReader<R> {
    r: R,
    dec: Decompress,
    prefix: Vec<u8>,
    win: [u8; crate::HEADER_BUF_LEN],
    win_start: u64,
    win_len: usize,
    stream_pos: u64,
    pos: u64,
    size: u64,
    caching: bool,
    eof: bool,
    err: Option<io::Error>,
}

impl<R> DeflateHeaderReader<R> {
    fn new(r: R, size: u64) -> Self {
        Self {
            r,
            dec: Decompress::new(false),
            prefix: Vec::new(),
            win: [0_u8; crate::HEADER_BUF_LEN],
            win_start: 0,
            win_len: 0,
            stream_pos: 0,
            pos: 0,
            size,
            caching: true,
            eof: false,
            err: None,
        }
    }
}

pub(crate) fn probe_deflate(r: impl Read, size: u64) -> crate::Result<DeflateProbe> {
    let mut dr = DeflateHeaderReader::new(
        BufReader::with_capacity(crate::HEADER_BUF_LEN, TrackIo::new(r)),
        size,
    );
    match imagesize::reader_size(&mut dr) {
        Err(imagesize::ImageError::IoError(e)) if dr.r.get_ref().io_err() => Err(e.into()),
        res => match crate::valid_size(res) {
            Ok(d) => {
                let animated = probe_deflate_animated(&mut dr)?;
                Ok(DeflateProbe::Done(Ok(d), animated))
            }
            Err(e) => {
                if dr.r.get_ref().io_err() {
                    return Err(io::Error::other(e).into());
                }
                if !dr.prefix.starts_with(&[0xFF, 0xD8]) {
                    return Ok(DeflateProbe::Done(Err(e), false));
                }
                if dr.stream_pos > dr.prefix.len() as u64 {
                    return Ok(DeflateProbe::NeedJpegRescan(e));
                }
                dr.caching = false;
                dr.pos = 0;
                let jpeg_res = crate::jpeg::size(&mut dr);
                if dr.r.get_ref().io_err() {
                    return Err(io::Error::other("底层读取失败").into());
                }
                Ok(DeflateProbe::Done(jpeg_res.ok_or(e), false))
            }
        },
    }
}

fn probe_deflate_animated<R: Read>(
    dr: &mut DeflateHeaderReader<BufReader<TrackIo<R>>>,
) -> crate::Result<bool> {
    let full = dr.prefix.len() as u64 == dr.size;
    let probe = match crate::probe_animated_prefix(&dr.prefix, full) {
        crate::AnimProbe::Animated => return Ok(true),
        crate::AnimProbe::Static => return Ok(false),
        crate::AnimProbe::NeedMoreHeader => {
            if dr.stream_pos > dr.prefix.len() as u64 {
                return Ok(false);
            }
            let cap = crate::HEADER_BUF_LEN.min(dr.size as usize);
            let mut head = [0_u8; crate::HEADER_BUF_LEN];
            if dr.seek(SeekFrom::Start(0)).is_err() {
                return Ok(false);
            }
            let n = match crate::read_up_to(dr, &mut head[..cap]) {
                Ok(n) => n,
                Err(e) if dr.r.get_ref().io_err() => return Err(e.into()),
                Err(_) => return Ok(false),
            };
            crate::probe_animated_prefix(&head[..n], n as u64 == dr.size)
        }
        other => other,
    };
    match probe {
        crate::AnimProbe::Animated => Ok(true),
        crate::AnimProbe::Static | crate::AnimProbe::NeedMoreHeader => Ok(false),
        crate::AnimProbe::NeedMorePng(off) => {
            dr.caching = false;
            match crate::probe_png_chunks(dr, 0, dr.size, off) {
                Ok(anim) => Ok(anim),
                Err(e) if dr.r.get_ref().io_err() => Err(e.into()),
                Err(_) => Ok(false),
            }
        }
    }
}

pub(crate) fn probe_deflate_stream_animated(
    r: impl Read,
    size: u64,
    entry_name: &str,
) -> crate::Result<bool> {
    let mut dr = DeflateHeaderReader::new(
        BufReader::with_capacity(crate::HEADER_BUF_LEN, TrackIo::new(r)),
        size,
    );
    let mut head = [0_u8; crate::HEADER_BUF_LEN];
    let cap = crate::HEADER_BUF_LEN.min(size as usize);
    let n = match crate::read_up_to(&mut dr, &mut head[..cap]) {
        Ok(n) => n,
        Err(e) if dr.r.get_ref().io_err() => return Err(e.into()),
        Err(_) => return Err(corrupt(entry_name, "压缩数据流损坏")),
    };
    if n < cap {
        return Err(corrupt(entry_name, "实际解压大小与中央目录不符"));
    }
    let full = n as u64 == size;
    match crate::probe_animated_prefix(&head[..n], full) {
        crate::AnimProbe::Animated => Ok(true),
        crate::AnimProbe::Static | crate::AnimProbe::NeedMoreHeader => Ok(false),
        crate::AnimProbe::NeedMorePng(off) => {
            dr.caching = false;
            match crate::probe_png_chunks(&mut dr, 0, size, off) {
                Ok(anim) => Ok(anim),
                Err(e) if dr.r.get_ref().io_err() => Err(e.into()),
                Err(_) => Err(corrupt(entry_name, "压缩数据流损坏")),
            }
        }
    }
}

pub(crate) fn probe_deflate_jpeg(r: impl Read, size: u64) -> Option<(u32, u32)> {
    let br = BufReader::with_capacity(crate::HEADER_BUF_LEN, r);
    let dec = flate2::bufread::DeflateDecoder::new(br).take(size);
    crate::jpeg::size(BufReader::with_capacity(crate::HEADER_BUF_LEN, dec))
}

impl<R: BufRead> Read for DeflateHeaderReader<R> {
    fn read(&mut self, mut dst: &mut [u8]) -> io::Result<usize> {
        let mut total = 0;
        while !dst.is_empty() {
            let src = match self.fill_buf() {
                Ok([]) => break,
                Ok(s) => s,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) if total > 0 => {
                    self.err = Some(e);
                    self.eof = false;
                    break;
                }
                Err(e) => return Err(e),
            };
            let n = src.len().min(dst.len());
            dst[..n].copy_from_slice(&src[..n]);
            self.consume(n);
            dst = &mut dst[n..];
            total += n;
        }
        Ok(total)
    }
}

impl<R: BufRead> BufRead for DeflateHeaderReader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        if self.pos >= self.size {
            return Ok(&[]);
        }
        if self.pos < self.prefix.len() as u64 {
            return Ok(&self.prefix[self.pos as usize..]);
        }
        if self.pos >= self.win_start && self.pos < self.stream_pos {
            return Ok(&self.win[(self.pos - self.win_start) as usize..self.win_len]);
        }
        if self.pos < self.win_start {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "无法回溯超出前缀缓存的偏移",
            ));
        }
        let inv = |e| io::Error::new(io::ErrorKind::InvalidData, e);
        while self.pos >= self.stream_pos && !self.eof {
            if let Some(e) = self.err.take() {
                self.eof = true;
                return Err(e);
            }
            let want = ((self.size - self.stream_pos) as usize).min(self.win.len());
            if want == 0 {
                self.eof = true;
                break;
            }
            let src = self.r.fill_buf()?;
            let empty = src.is_empty();
            let fl = [FlushDecompress::None, FlushDecompress::Finish][usize::from(empty)];
            let (i0, o0) = (self.dec.total_in(), self.dec.total_out());
            let st = self.dec.decompress(src, &mut self.win[..want], fl);
            let (used, made) = (
                (self.dec.total_in() - i0) as usize,
                (self.dec.total_out() - o0) as usize,
            );
            self.r.consume(used);
            if made > 0 {
                self.win_start = self.stream_pos;
                self.win_len = made;
                self.stream_pos += made as u64;
                if self.caching && self.prefix.len() < PREFIX_CAP {
                    let room = PREFIX_CAP - self.prefix.len();
                    self.prefix.extend_from_slice(&self.win[..made.min(room)]);
                }
            }
            match st {
                Ok(s) => self.eof = s == Status::StreamEnd || (made == 0 && (empty || used == 0)),
                Err(e) if made > 0 => self.err = Some(inv(e)),
                Err(e) => {
                    self.eof = true;
                    return Err(inv(e));
                }
            }
        }
        if self.pos < self.prefix.len() as u64 {
            Ok(&self.prefix[self.pos as usize..])
        } else if self.pos >= self.win_start && self.pos < self.stream_pos {
            Ok(&self.win[(self.pos - self.win_start) as usize..self.win_len])
        } else {
            Ok(&[])
        }
    }
    fn consume(&mut self, amt: usize) {
        self.pos = self.pos.saturating_add(amt as u64);
    }
}

impl<R> Seek for DeflateHeaderReader<R> {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let pos = match from {
            SeekFrom::Start(o) => i128::from(o),
            SeekFrom::Current(o) => i128::from(self.pos) + i128::from(o),
            SeekFrom::End(o) => i128::from(self.size) + i128::from(o),
        };
        self.pos = u64::try_from(pos).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use super::*;

    #[test]
    fn deflate_header_reader_keeps_prefix_bounded_across_large_bad_jpeg() {
        let size = 2 * 1024 * 1024;
        let mut raw = vec![0_u8; size];
        raw[0] = 0xFF;
        raw[1] = 0xD8;
        let mut enc = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::fast());
        enc.write_all(&raw).unwrap();
        let comp = enc.finish().unwrap();

        let mut dr = DeflateHeaderReader::new(
            BufReader::with_capacity(crate::HEADER_BUF_LEN, comp.as_slice()),
            size as u64,
        );
        assert!(imagesize::reader_size(&mut dr).is_err());
        assert!(dr.prefix.len() <= PREFIX_CAP);
        dr.caching = false;
        dr.pos = 0;
        assert_eq!(crate::jpeg::size(&mut dr), None);
        assert_eq!(dr.stream_pos, size as u64);
        assert!(dr.prefix.len() <= PREFIX_CAP);
        assert!(dr.prefix.capacity() <= PREFIX_CAP * 2);
    }
}
