use std::ops::Deref;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};

use crate::{Reader, Result};

/// 最多留这么多空闲连接。并发超过时按需新建，用完多出来的直接关掉。
const MAX_IDLE: usize = 16;

static NEXT_SLOT: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static PREFERRED_SLOT: usize = NEXT_SLOT.fetch_add(1, Ordering::Relaxed) % MAX_IDLE;
}

/// 每个空闲槽独立对齐到缓存行，消除多线程借还连接时的伪共享与单锁争用。
#[repr(align(64))]
struct Slot(Mutex<Option<Reader>>);

impl Slot {
    fn try_lock(&self) -> Option<MutexGuard<'_, Option<Reader>>> {
        match self.0.try_lock() {
            Ok(g) => Some(g),
            Err(TryLockError::Poisoned(e)) => Some(e.into_inner()),
            Err(TryLockError::WouldBlock) => None,
        }
    }
}

/// 只读连接池。连接按需打开，用完放回，下次复用它的页缓存和预编译语句。
pub struct ReaderPool {
    path: PathBuf,
    slots: [Slot; MAX_IDLE],
}

impl ReaderPool {
    /// 不在这里打开连接；数据库要先由 [`crate::Store::open`] 完成迁移。
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            slots: std::array::from_fn(|_| Slot(Mutex::new(None))),
        }
    }

    pub fn get(&self) -> Result<PooledReader<'_>> {
        let start = PREFERRED_SLOT.with(|&slot| slot);
        for offset in 0..MAX_IDLE {
            let slot = (start + offset) % MAX_IDLE;
            if let Some(mut g) = self.slots[slot].try_lock()
                && let Some(reader) = g.take()
            {
                return Ok(PooledReader {
                    pool: self,
                    slot,
                    reader: Some(reader),
                });
            }
        }
        // 打开新连接时不持任何槽锁，保持与 LIFECYCLE 锁分离（INV-S7）。
        Ok(PooledReader {
            pool: self,
            slot: start,
            reader: Some(Reader::open(&self.path)?),
        })
    }
}

pub struct PooledReader<'a> {
    pool: &'a ReaderPool,
    slot: usize,
    reader: Option<Reader>,
}

impl Deref for PooledReader<'_> {
    type Target = Reader;
    fn deref(&self) -> &Reader {
        self.reader.as_ref().expect("连接只在 drop 时取走")
    }
}

impl Drop for PooledReader<'_> {
    fn drop(&mut self) {
        let mut leftover = self.reader.take();
        if leftover.is_some() {
            for offset in 0..MAX_IDLE {
                let slot = (self.slot + offset) % MAX_IDLE;
                if let Some(mut g) = self.pool.slots[slot].try_lock()
                    && g.is_none()
                {
                    *g = leftover.take();
                    break;
                }
            }
        }
        // 超出上限的连接在释放所有槽锁后析构，不与 LIFECYCLE 交叉持锁（INV-S7）。
        drop(leftover);
    }
}
