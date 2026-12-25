//! Los dos cifrados de los ZIP: el clásico, que es de 1990, y el de WinZip, con AES.

use aes::cipher::{Block, BlockCipherEncrypt, KeyInit};
use aes::{Aes128, Aes192, Aes256};
use hmac::{Hmac, Mac};
use sha1::Sha1;

/// Lo que ocupa la firma del final con AES.
const SEAL: usize = 10;
const CLASSIC: usize = 12;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Cipher {
    /// Con el octeto que tiene que salir al final de su cabecera, que puede ser uno de dos.
    Classic([u8; 2]),
    /// 1, 2 o 3: claves de 128, 192 o 256 bits.
    Aes(u8),
}

impl Cipher {
    /// Lo descifrado, o `None` si no es esa la contraseña. El clásico acierta por
    /// casualidad una vez de cada cien: hay que comprobar además lo que salga.
    pub fn open(self, password: &str, data: &[u8]) -> Option<Vec<u8>> {
        match self {
            Self::Classic(check) => classic(password.as_bytes(), data, check),
            Self::Aes(strength) => modern(password.as_bytes(), data, strength),
        }
    }
}

fn classic(password: &[u8], data: &[u8], check: [u8; 2]) -> Option<Vec<u8>> {
    let mut keys = [0x1234_5678_u32, 0x2345_6789, 0x3456_7890];
    for b in password {
        stir(&mut keys, *b);
    }
    let mut out = Vec::with_capacity(data.len());
    for (i, b) in data.iter().enumerate() {
        let t = (keys[2] | 2) & 0xffff;
        let plain = b ^ (t.wrapping_mul(t ^ 1) >> 8) as u8;
        stir(&mut keys, plain);
        if i + 1 == CLASSIC && !check.contains(&plain) {
            return None;
        }
        out.push(plain);
    }
    (out.len() >= CLASSIC).then(|| out.split_off(CLASSIC))
}

fn stir(keys: &mut [u32; 3], b: u8) {
    keys[0] = crc(keys[0], b);
    keys[1] = keys[1]
        .wrapping_add(keys[0] & 0xff)
        .wrapping_mul(134_775_813)
        .wrapping_add(1);
    keys[2] = crc(keys[2], (keys[1] >> 24) as u8);
}

fn crc(sum: u32, b: u8) -> u32 {
    const TABLE: [u32; 256] = {
        let mut all = [0; 256];
        let mut i = 0;
        while i < 256 {
            let mut c = i as u32;
            let mut n = 0;
            while n < 8 {
                c = (c >> 1) ^ (0xedb8_8320 & (c & 1).wrapping_neg());
                n += 1;
            }
            all[i] = c;
            i += 1;
        }
        all
    };
    (sum >> 8) ^ TABLE[((sum ^ u32::from(b)) & 0xff) as usize]
}

/// La suma de comprobación de unos datos.
pub fn sum(data: &[u8]) -> u32 {
    !data.iter().fold(!0, |sum, b| crc(sum, *b))
}

fn modern(password: &[u8], data: &[u8], strength: u8) -> Option<Vec<u8>> {
    let size = match strength {
        1 => 16,
        2 => 24,
        3 => 32,
        _ => return None,
    };
    // Sal, dos octetos para descartar la contraseña, los datos y su firma.
    let (salt, rest) = data.split_at_checked(size / 2)?;
    let (check, rest) = rest.split_at_checked(2)?;
    let (body, seal) = rest.split_at_checked(rest.len().checked_sub(SEAL)?)?;
    let keys = stretch(password, salt, 2 * size + 2)?;
    if keys[2 * size..] != *check {
        return None;
    }
    let mut mac = <Hmac<Sha1> as hmac::KeyInit>::new_from_slice(&keys[size..2 * size]).ok()?;
    mac.update(body);
    mac.verify_truncated_left(seal).ok()?;
    let mut out = body.to_vec();
    let key = &keys[..size];
    match strength {
        1 => count(&Aes128::new_from_slice(key).ok()?, &mut out),
        2 => count(&Aes192::new_from_slice(key).ok()?, &mut out),
        _ => count(&Aes256::new_from_slice(key).ok()?, &mut out),
    }
    Some(out)
}

/// AES en modo contador, que aquí empieza en uno y va al revés que en otros sitios.
fn count<C: BlockCipherEncrypt>(cipher: &C, data: &mut [u8]) {
    for (n, part) in (1_u64..).zip(data.chunks_mut(16)) {
        let mut block = Block::<C>::default();
        block[..8].copy_from_slice(&n.to_le_bytes());
        cipher.encrypt_block(&mut block);
        for (b, k) in part.iter_mut().zip(block.iter()) {
            *b ^= k;
        }
    }
}

/// PBKDF2 con las mil vueltas que fija el formato.
fn stretch(password: &[u8], salt: &[u8], len: usize) -> Option<Vec<u8>> {
    let base = <Hmac<Sha1> as hmac::KeyInit>::new_from_slice(password).ok()?;
    let turn = |parts: &[&[u8]]| {
        let mut mac = base.clone();
        parts.iter().for_each(|p| mac.update(p));
        mac.finalize().into_bytes()
    };
    let mut out = Vec::new();
    for n in 1_u32.. {
        let mut last = turn(&[salt, &n.to_be_bytes()]);
        let mut all = last;
        for _ in 1..1000 {
            last = turn(&[&last]);
            for (a, b) in all.iter_mut().zip(&last) {
                *a ^= b;
            }
        }
        out.extend_from_slice(&all);
        if out.len() >= len {
            break;
        }
    }
    out.truncate(len);
    Some(out)
}
