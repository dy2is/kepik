//! Test double for DPAPI on a runner that has neither Windows nor WSL. It keeps
//! the two properties the tests rely on: another binding or a changed byte is
//! refused. It protects nothing and is compiled for tests only.
use super::{io, unavailable, Digest, Sha256};

const NONCE: usize = 16;
const TAG: usize = 32;

fn mask(binding: &[u8], nonce: &[u8], data: &[u8]) -> Vec<u8> {
    data.chunks(TAG)
        .enumerate()
        .flat_map(|(block, chunk)| {
            let key = Sha256::new()
                .chain_update(binding)
                .chain_update(nonce)
                .chain_update(block.to_le_bytes())
                .finalize();
            chunk
                .iter()
                .zip(key)
                .map(|(a, b)| a ^ b)
                .collect::<Vec<_>>()
        })
        .collect()
}

fn tag(binding: &[u8], nonce: &[u8], data: &[u8]) -> Vec<u8> {
    Sha256::new()
        .chain_update(b"tag")
        .chain_update(binding)
        .chain_update(nonce)
        .chain_update(data)
        .finalize()
        .to_vec()
}

pub(super) fn transform(binding: &[u8], data: &[u8], protect: bool) -> io::Result<Vec<u8>> {
    if protect {
        let nonce = uuid::Uuid::new_v4().into_bytes();
        return Ok([
            &nonce,
            &*tag(binding, &nonce, data),
            &*mask(binding, &nonce, data),
        ]
        .concat());
    }
    if data.len() < NONCE + TAG {
        return Err(unavailable());
    }
    let (nonce, rest) = data.split_at(NONCE);
    let (expected, sealed) = rest.split_at(TAG);
    let plain = mask(binding, nonce, sealed);
    if tag(binding, nonce, &plain) != expected {
        return Err(unavailable());
    }
    Ok(plain)
}
