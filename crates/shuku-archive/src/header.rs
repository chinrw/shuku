use std::io::{self, BufRead, BufReader, Read, Seek, SeekFrom};

use flate2::{Decompress, FlushDecompress, Status};

/// 4 KiB 分块解压并缓存头部前缀供 `imagesize` 与后备 JPEG 回看，不预先解压像素块。
struct DeflateHeaderReader<R> {
    r: R,
    dec: Decompress,
    buf: Vec<u8>,
    pos: u64,
    size: u64,
    eof: bool,
    err: Option<io::Error>,
}

pub(crate) fn probe_deflate(
    r: impl Read,
    size: u64,
) -> crate::Result<std::result::Result<(u32, u32), String>> {
    let r = BufReader::with_capacity(crate::HEADER_BUF_LEN, r);
    let dec = Decompress::new(false);
    crate::probe_seekable(DeflateHeaderReader {
        r,
        dec,
        buf: Vec::new(),
        pos: 0,
        size,
        eof: false,
        err: None,
    })
}

impl<R: BufRead> Read for DeflateHeaderReader<R> {
    fn read(&mut self, dst: &mut [u8]) -> io::Result<usize> {
        let src = self.fill_buf()?;
        let n = src.len().min(dst.len());
        dst[..n].copy_from_slice(&src[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl<R: BufRead> BufRead for DeflateHeaderReader<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        let mut out = [0_u8; 4096];
        let inv = |e| io::Error::new(io::ErrorKind::InvalidData, e);
        while self.pos >= self.buf.len() as u64 && self.pos < self.size && !self.eof {
            if let Some(e) = self.err.take() {
                self.eof = true;
                return Err(e);
            }
            let want = ((self.size - self.buf.len() as u64) as usize).min(out.len());
            let src = self.r.fill_buf()?;
            let empty = src.is_empty();
            let fl = [FlushDecompress::None, FlushDecompress::Finish][usize::from(empty)];
            let (i0, o0) = (self.dec.total_in(), self.dec.total_out());
            let st = self.dec.decompress(src, &mut out[..want], fl);
            let (used, made) = (self.dec.total_in() - i0, self.dec.total_out() - o0);
            self.r.consume(used as usize);
            self.buf.extend_from_slice(&out[..made as usize]);
            match st {
                Ok(s) => self.eof = s == Status::StreamEnd || (made == 0 && (empty || used == 0)),
                Err(e) if made > 0 => self.err = Some(inv(e)),
                Err(e) => {
                    self.eof = true;
                    return Err(inv(e));
                }
            }
        }
        Ok(&self.buf[self.pos.min(self.buf.len() as u64) as usize..])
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
