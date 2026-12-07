//! SHA-256 (FIPS 180-4), for the clipboard clearer: the script's `digest` (python3 hashlib) without python3.
//! The clearer hashes the value it copied, so the hasher's block, state and message schedule are wiped after use.

use zeroize::Zeroize;

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01,
    0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc,
    0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147,
    0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08,
    0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// A running SHA-256: `update` with the bytes in any pieces, then `hex`.
pub struct Sha256 {
    h: [u32; 8],
    block: [u8; 64],
    used: usize,
    len: u64,
}

impl Sha256 {
    pub fn new() -> Sha256 {
        Sha256 {
            h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            block: [0; 64],
            used: 0,
            len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.len = self.len.wrapping_add(data.len() as u64);
        while !data.is_empty() {
            let n = (64 - self.used).min(data.len());
            self.block[self.used..self.used + n].copy_from_slice(&data[..n]);
            self.used += n;
            data = &data[n..];
            if self.used == 64 {
                self.compress();
                self.used = 0;
            }
        }
    }

    fn compress(&mut self) {
        let mut w = [0u32; 64];
        for (i, c) in self.block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*c);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in self.h.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *x = x.wrapping_add(y);
        }
        w.zeroize();
    }

    /// Finishes the digest; the hasher is spent after it (a borrow, so no copy of the block is left behind by a move).
    pub fn hex(&mut self) -> String {
        let bits = self.len.wrapping_mul(8);
        self.update(&[0x80]);
        while self.used != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        self.h.iter().map(|x| format!("{x:08x}")).collect()
    }
}

impl Drop for Sha256 {
    fn drop(&mut self) {
        self.block.zeroize();
        self.h.zeroize();
        #[cfg(test)]
        hook::DROPS.with(|d| d.borrow_mut().push((self.block.iter().all(|&b| b == 0), self.h.iter().all(|&x| x == 0))));
    }
}

#[cfg(test)]
pub mod hook {
    use std::cell::RefCell;
    // (block all zero, state all zero) for each hasher dropped on this thread
    thread_local!(pub static DROPS: RefCell<Vec<(bool, bool)>> = const { RefCell::new(Vec::new()) });
    pub fn take() -> Vec<(bool, bool)> {
        DROPS.with(|d| std::mem::take(&mut *d.borrow_mut()))
    }
}

/// The lowercase hex digest of `data`, as `hashlib.sha256(data).hexdigest()` prints it.
pub fn hex_digest(data: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(data);
    h.hex()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::process::{Command, Stdio};

    // known answers: FIPS 180-4 examples (NIST CSRC) and the empty string
    #[test]
    fn known_answer_empty() {
        assert_eq!(hex_digest(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
    }
    #[test]
    fn known_answer_abc() {
        assert_eq!(hex_digest(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
    #[test]
    fn known_answer_two_blocks_56_bytes() {
        let m = b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq";
        assert_eq!(m.len(), 56);
        assert_eq!(hex_digest(m), "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1");
    }
    #[test]
    fn known_answer_million_a() {
        assert_eq!(hex_digest(&vec![b'a'; 1_000_000]), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }
    #[test]
    fn known_answer_million_a_in_odd_pieces() {
        let mut h = Sha256::new();
        let a = vec![b'a'; 1_000_000];
        let mut i = 0;
        for step in [1usize, 63, 64, 65, 127, 1000].iter().cycle() {
            if i >= a.len() {
                break;
            }
            let j = (i + step).min(a.len());
            h.update(&a[i..j]);
            i = j;
        }
        assert_eq!(h.hex(), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    // the clearer compares this digest with the script's: python3 hashlib over the same bytes
    fn python_digest(data: &[u8]) -> String {
        let prog = std::env::temp_dir().join(format!("ade-secrets-digest-{}.py", std::process::id()));
        std::fs::write(&prog, "import hashlib, sys; print(hashlib.sha256(sys.stdin.buffer.read()).hexdigest())\n").unwrap();
        let mut c = Command::new("python3")
            .arg("-I")
            .arg(&prog)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("python3");
        c.stdin.take().unwrap().write_all(data).unwrap();
        let out = c.wait_with_output().unwrap();
        let _ = std::fs::remove_file(&prog);
        assert!(out.status.success());
        String::from_utf8(out.stdout).unwrap().trim_end().to_string()
    }
    // the clearer holds a hasher for up to --for seconds: dropping one wipes its block (the value's last bytes) and its
    // state, also after hex, as the zeroized drop hook in cmd.rs shows for get
    #[test]
    fn drop_wipes_the_block_and_the_state() {
        hook::take();
        let mut h = Sha256::new();
        h.update(b"fixture-value-in-the-block");
        drop(h);
        let mut h = Sha256::new();
        h.update(&[b'v'; 100]); // one block compressed, 36 bytes left in the next
        assert_eq!(h.hex().len(), 64);
        drop(h);
        assert_eq!(hex_digest(b"abc").len(), 64);
        assert_eq!(hook::take(), vec![(true, true); 3]);
    }

    #[test]
    fn matches_the_scripts_python3_digest() {
        let mut cases: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"fixture-value-1".to_vec(),
            b"fixture-\xff\xfe\x80-value".to_vec(),
            b"line\nwith\r\ncontrol\x00bytes\x1b[0m".to_vec(),
        ];
        for n in [55usize, 56, 57, 63, 64, 65, 119, 120, 128, 4097] {
            cases.push((0..n).map(|i| (i * 37 % 256) as u8).collect());
        }
        for c in cases {
            assert_eq!(hex_digest(&c), python_digest(&c), "for {} bytes", c.len());
        }
    }
}
