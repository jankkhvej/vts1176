//! `vts_fat::Volume` for tests that do not care about waiting: each call is
//! polled until it is over.

#![allow(dead_code, reason = "each test uses a part of it")]

use std::pin::pin;
use std::task::{Context, Poll, Waker};

use vts_fat::{Blocks, BlocksMut, Dir, Entry, Error, File};

type Result<T, B> = std::result::Result<T, Error<<B as Blocks>::Error>>;

pub struct Volume<B>(vts_fat::Volume<B>);

pub fn wait<T>(f: impl Future<Output = T>) -> T {
    let mut f = pin!(f);
    loop {
        if let Poll::Ready(value) = f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            return value;
        }
    }
}

impl<B: Blocks> Volume<B> {
    pub fn mount(disk: B) -> Result<Self, B> {
        wait(vts_fat::Volume::mount(disk)).map(Volume)
    }

    pub fn disk(&mut self) -> &mut B {
        self.0.disk()
    }

    pub fn size(&self) -> u32 {
        self.0.size()
    }

    pub fn cluster_bytes(&self) -> u32 {
        self.0.cluster_bytes()
    }

    pub fn root(&self) -> Dir {
        self.0.root()
    }

    pub fn find(&mut self, path: &str) -> Result<Entry, B> {
        wait(self.0.find(path))
    }

    pub fn open(&mut self, path: &str) -> Result<File, B> {
        wait(self.0.open(path))
    }

    pub fn next(&mut self, dir: &mut Dir) -> Result<Option<Entry>, B> {
        wait(self.0.next(dir))
    }

    pub fn read(&mut self, file: &mut File, buf: &mut [u8]) -> Result<usize, B> {
        wait(self.0.read(file, buf))
    }
}

impl<B: BlocksMut> Volume<B> {
    pub fn save(&mut self, path: &str, bytes: &[u8], keep_old: bool) -> Result<(), B> {
        wait(self.0.save(path, bytes, keep_old))
    }

    pub fn remove(&mut self, path: &str) -> Result<(), B> {
        wait(self.0.remove(path))
    }
}
