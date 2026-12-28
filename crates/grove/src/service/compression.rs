//! Compressing the traffic of one direction of a TCP connection, in blocks that
//! can each be read as soon as they arrive.

use std::io;

use zstd::{
    stream::raw::{Decoder, Encoder, InBuffer, Operation, OutBuffer},
    zstd_safe::{CParameter, DParameter},
};

/// The most traffic, and the most bytes, that one block holds.
// spec: MWIR#compressed-traffic
pub(crate) const MAX_BLOCK: usize = 65_536;

// spec: MWIR#compressed-traffic
pub(crate) const HEAD: usize = 4;
const LARGEST_WINDOW: u32 = 20;

/// A fair ratio for little memory: every connection has an encoder at each end,
/// of about 1.5 MB at this window.
const LEVEL: i32 = 3;
const WINDOW: u32 = 18;

/// How many blocks in a row can fail to shrink before no more are tried.
const TRIES: u32 = 4;
/// How much traffic then passes before trying again, which doubles each time.
const FIRST_PAUSE: u64 = 1 << 20;
const LAST_PAUSE: u64 = 1 << 28;

mod kind {
    pub(super) const PLAIN: u8 = 0;
    pub(super) const NEW_FRAME: u8 = 1;
    pub(super) const SAME_FRAME: u8 = 2;
}

pub(crate) struct Compressor {
    /// Nothing while no block is tried.
    encoder: Option<Encoder<'static>>,
    /// Whether the other end has all that the encoder's frame holds so far.
    in_frame: bool,
    /// How many blocks in a row have not shrunk.
    failed: u32,
    /// How much traffic is yet to pass before trying again.
    pausing: u64,
    next_pause: u64,
}

impl Default for Compressor {
    fn default() -> Self {
        Self {
            encoder: None,
            in_frame: false,
            failed: 0,
            pausing: 0,
            next_pause: FIRST_PAUSE,
        }
    }
}

impl Compressor {
    /// Put `traffic`, of 1 to [`MAX_BLOCK`] bytes, in `block` in place of what
    /// is there.
    // spec: MWIR#compressed-traffic
    // spec: MSVC#compression
    pub(crate) fn compress(&mut self, traffic: &[u8], block: &mut Vec<u8>) -> io::Result<()> {
        debug_assert!((1..=MAX_BLOCK).contains(&traffic.len()));
        if self.pausing > 0 {
            self.pausing = self.pausing.saturating_sub(traffic.len() as u64);
            plain(traffic, block);
            return Ok(());
        }
        let kind = match self.in_frame {
            true => kind::SAME_FRAME,
            false => kind::NEW_FRAME,
        };
        let encoder = match &mut self.encoder {
            Some(encoder) => {
                if !self.in_frame {
                    encoder.reinit()?;
                }
                encoder
            }
            None => {
                let mut encoder = Encoder::new(LEVEL)?;
                encoder.set_parameter(CParameter::WindowLog(WINDOW))?;
                self.encoder.insert(encoder)
            }
        };
        if shrink(encoder, traffic, block)? {
            head(kind, block.len() - HEAD, block);
            self.in_frame = true;
            self.failed = 0;
            self.next_pause = FIRST_PAUSE;
            return Ok(());
        }
        plain(traffic, block);
        self.in_frame = false;
        self.failed += 1;
        if self.failed >= TRIES {
            self.failed = 0;
            self.encoder = None;
            self.pausing = self.next_pause;
            self.next_pause = LAST_PAUSE.min(self.next_pause * 2);
        }
        Ok(())
    }
}

/// Compress all of `traffic` after the room for a head, and say whether it came
/// to less than it was.
fn shrink(encoder: &mut Encoder<'_>, traffic: &[u8], block: &mut Vec<u8>) -> io::Result<bool> {
    block.clear();
    block.resize(HEAD + traffic.len(), 0);
    let mut input = InBuffer::around(traffic);
    let mut output = OutBuffer::around_pos(block.as_mut_slice(), HEAD);
    let mut flushing = false;
    loop {
        let left = match flushing {
            false => {
                encoder.run(&mut input, &mut output)?;
                flushing = input.pos() == traffic.len();
                1
            }
            true => encoder.flush(&mut output)?,
        };
        let written = output.pos();
        if left == 0 && written < HEAD + traffic.len() {
            block.truncate(written);
            return Ok(true);
        }
        if written == HEAD + traffic.len() {
            return Ok(false);
        }
    }
}

fn head(kind: u8, len: usize, block: &mut [u8]) {
    let len = (len as u32).to_be_bytes();
    block[..HEAD].copy_from_slice(&[kind, len[1], len[2], len[3]]);
}

fn plain(traffic: &[u8], block: &mut Vec<u8>) {
    block.clear();
    block.resize(HEAD, 0);
    head(kind::PLAIN, traffic.len(), block);
    block.extend_from_slice(traffic);
}

fn invalid(why: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, why)
}

#[derive(Default)]
pub(crate) struct Decompressor {
    decoder: Option<Decoder<'static>>,
    /// Whether a frame has begun and not ended.
    in_frame: bool,
}

/// What is to be done with the bytes of a block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Block {
    Plain(usize),
    Compressed(usize),
}

impl Decompressor {
    /// Read the head of a block, and make ready for its bytes.
    // spec: MWIR#compressed-traffic
    pub(crate) fn begin(&mut self, head: [u8; HEAD]) -> io::Result<Block> {
        let [kind, len @ ..] = head;
        let len = u32::from_be_bytes([0, len[0], len[1], len[2]]) as usize;
        if !(1..=MAX_BLOCK).contains(&len) {
            return Err(invalid("a block of no length that one can have"));
        }
        match kind {
            kind::PLAIN => Ok(Block::Plain(len)),
            kind::NEW_FRAME => {
                match &mut self.decoder {
                    Some(decoder) => decoder.reinit()?,
                    None => {
                        let mut decoder = Decoder::new()?;
                        decoder.set_parameter(DParameter::WindowLogMax(LARGEST_WINDOW))?;
                        self.decoder = Some(decoder);
                    }
                }
                self.in_frame = true;
                Ok(Block::Compressed(len))
            }
            kind::SAME_FRAME if self.in_frame => Ok(Block::Compressed(len)),
            kind::SAME_FRAME => Err(invalid("a block that continues no frame")),
            _ => Err(invalid("a block of a kind that is not known")),
        }
    }

    /// Decompress some of `block`, taking what is read off its front, and say
    /// how much of `traffic` that filled. The block is done with once nothing
    /// is left of it and `traffic` was not filled.
    pub(crate) fn decompress(
        &mut self,
        block: &mut &[u8],
        traffic: &mut [u8],
    ) -> io::Result<usize> {
        let Some(decoder) = self.decoder.as_mut().filter(|_| self.in_frame) else {
            // Whatever is left of a block is not of the frame it began with.
            return match block.is_empty() {
                true => Ok(0),
                false => Err(invalid("more in a block than its frame")),
            };
        };
        let mut input = InBuffer::around(block);
        let mut output = OutBuffer::around(traffic);
        let left = decoder.run(&mut input, &mut output)?;
        let (read, written) = (input.pos(), output.pos());
        if left == 0 {
            self.in_frame = false;
        } else if read == 0 && written == 0 && !block.is_empty() {
            return Err(invalid("a block that comes to nothing"));
        }
        *block = &block[read..];
        Ok(written)
    }
}

#[cfg(test)]
mod tests {
    use rand::{RngExt, SeedableRng, rngs::StdRng};

    use super::*;

    /// Read one block off the front of these.
    fn read(from: &mut Decompressor, blocks: &mut &[u8]) -> io::Result<Vec<u8>> {
        let (head, rest) = blocks.split_first_chunk().unwrap();
        let block = from.begin(*head)?;
        let (Block::Plain(len) | Block::Compressed(len)) = block;
        let (mut bytes, rest) = rest.split_at(len);
        *blocks = rest;
        if block == Block::Plain(len) {
            return Ok(bytes.to_vec());
        }
        let mut traffic = Vec::new();
        loop {
            // Less room than a block comes to.
            let mut some = [0; 1000];
            let len = from.decompress(&mut bytes, &mut some)?;
            traffic.extend_from_slice(&some[..len]);
            if bytes.is_empty() && len < some.len() {
                return Ok(traffic);
            }
        }
    }

    fn compress(with: &mut Compressor, traffic: &[u8]) -> Vec<u8> {
        let mut block = Vec::new();
        with.compress(traffic, &mut block).unwrap();
        block
    }

    fn noise(random: &mut StdRng, len: usize) -> Vec<u8> {
        (0..len).map(|_| random.random()).collect()
    }

    // spec: MWIR#compressed-traffic
    #[test]
    fn each_block_gives_its_traffic_by_itself() {
        let (mut compressor, mut decompressor) = Default::default();
        let rows = "patient,facility,2026-12-28\n".repeat(400);
        let mut first = None;
        for kind in [1, 2, 2] {
            let block = compress(&mut compressor, rows.as_bytes());
            assert_eq!(block[0], kind);
            let first = *first.get_or_insert(block.len());
            assert!(
                kind == 1 || block.len() < first,
                "it learns from what came before"
            );
            let mut left = &block[..];
            assert_eq!(read(&mut decompressor, &mut left).unwrap(), rows.as_bytes());
            assert!(left.is_empty());
        }
    }

    // spec: MWIR#compressed-traffic
    // spec: MSVC#compression
    #[test]
    fn what_does_not_shrink_goes_as_it_is_and_is_soon_given_up_on() {
        let mut random = StdRng::seed_from_u64(1);
        let mut compressor = Compressor::default();
        let text = vec![b'a'; 1000];
        assert_eq!(compress(&mut compressor, &text)[0], 1);
        let block = compress(&mut compressor, &noise(&mut random, 1000));
        assert_eq!((block[0], block.len()), (0, 1000 + HEAD));
        assert_eq!(compress(&mut compressor, &text)[0], 1, "a new frame");

        for _ in 0..TRIES {
            assert_eq!(compress(&mut compressor, &noise(&mut random, 1000))[0], 0);
        }
        assert!(compressor.encoder.is_none());
        let mut passed = 0;
        while compress(&mut compressor, &text)[0] == 0 {
            passed += text.len() as u64;
        }
        assert!(
            (FIRST_PAUSE..FIRST_PAUSE + 1000).contains(&passed),
            "{passed}"
        );
        assert_eq!(compress(&mut compressor, &text)[0], 2);
    }

    // spec: MWIR#compressed-traffic
    #[test]
    fn any_traffic_comes_back_as_it_was() {
        let mut random = StdRng::seed_from_u64(2);
        for _ in 0..10 {
            let (mut compressor, mut decompressor) = Default::default();
            for _ in 0..25 {
                let len = match random.random_range(0..4) {
                    0 => MAX_BLOCK,
                    1 => 1,
                    _ => random.random_range(1..=MAX_BLOCK),
                };
                let traffic = match random.random_range(0..3) {
                    0 => noise(&mut random, len),
                    1 => vec![random.random(); len],
                    _ => (0..len).map(|_| random.random_range(b'a'..b'e')).collect(),
                };
                let block = compress(&mut compressor, &traffic);
                assert!(block.len() <= HEAD + traffic.len());
                assert_eq!(read(&mut decompressor, &mut &block[..]).unwrap(), traffic);
            }
        }
    }

    // spec: MWIR#compressed-traffic
    #[test]
    fn a_block_that_breaks_the_rules_is_refused() {
        let refused = |blocks: &[u8]| read(&mut Decompressor::default(), &mut &blocks[..]).is_err();
        assert!(refused(&[0, 0, 0, 0]), "no length");
        assert!(
            Decompressor::default().begin([0, 1, 0, 1]).is_err(),
            "too long"
        );
        assert!(Decompressor::default().begin([0, 1, 0, 0]).is_ok());
        assert!(refused(&[3, 0, 0, 1, 0]), "a kind that isn't known");
        assert!(refused(&[2, 0, 0, 1, 0]), "a frame that never began");
        assert!(refused(&[1, 0, 0, 4, 1, 2, 3, 4]), "no Zstandard");

        let framed = |frame: &[u8]| {
            let mut block = vec![0; HEAD];
            head(kind::NEW_FRAME, frame.len(), &mut block);
            block.extend_from_slice(frame);
            block
        };
        let with_window = |window| {
            let mut frame = zstd::Encoder::new(Vec::new(), 1).unwrap();
            frame.set_parameter(CParameter::WindowLog(window)).unwrap();
            io::Write::write_all(&mut frame, &[7; 100]).unwrap();
            framed(&frame.finish().unwrap())
        };
        assert!(!refused(&with_window(20)));
        assert!(refused(&with_window(21)), "a window over 1 MiB");

        let whole = with_window(18);
        let twice = framed(&[&whole[HEAD..], &whole[HEAD..]].concat());
        assert!(refused(&twice), "two frames in one block");
        let mut decompressor = Decompressor::default();
        read(&mut decompressor, &mut &whole[..]).unwrap();
        assert!(
            decompressor.begin([2, 0, 0, 1]).is_err(),
            "a frame that has ended"
        );
        assert!(
            read(&mut decompressor, &mut &whole[..]).is_ok(),
            "the next frame"
        );

        // The frame's header with a dictionary's ID in it.
        let mut with_dictionary = whole[HEAD..].to_vec();
        with_dictionary[4] |= 1;
        with_dictionary.insert(6, 42);
        assert!(refused(&framed(&with_dictionary)), "a dictionary");
    }

    // spec: MWIR#compressed-traffic
    #[test]
    fn a_few_bytes_that_come_to_a_great_many_are_let_out_bit_by_bit() {
        let mut compressor = Compressor::default();
        let block = compress(&mut compressor, &[0; MAX_BLOCK]);
        assert!(block.len() < 200);
        let mut decompressor = Decompressor::default();
        decompressor.begin(*block.first_chunk().unwrap()).unwrap();
        let mut bytes = &block[HEAD..];
        let mut some = [1; 100];
        assert_eq!(decompressor.decompress(&mut bytes, &mut some).unwrap(), 100);
    }
}
