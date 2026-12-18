// Session-only fixture grant. The caller can request an operation, never a token.
use ring::{
    aead, digest,
    rand::{SecureRandom, SystemRandom},
};
use std::{
    io::{self, Write},
    net::{Ipv4Addr, SocketAddr, TcpStream},
};
use zeroize::Zeroizing;

pub struct Grant {
    key: aead::LessSafeKey,
    sealed: Vec<u8>,
    nonce: [u8; 12],
    destination: SocketAddr,
}
impl Grant {
    pub fn issue(port: u16) -> Option<(Self, digest::Digest)> {
        let rand = SystemRandom::new();
        let mut raw = Zeroizing::new([0u8; 32]);
        rand.fill(&mut raw[..]).ok()?;
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_256_GCM, &raw[..]).ok()?);
        let mut nonce = [0; 12];
        rand.fill(&mut nonce).ok()?;
        rand.fill(&mut raw[..]).ok()?;
        let mut req = Zeroizing::new(Vec::with_capacity(256));
        req.extend_from_slice(b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer ");
        for b in raw.iter() {
            write!(req, "{b:02x}").ok()?;
        }
        req.extend_from_slice(b"\r\nConnection: close\r\n\r\n");
        let verifier = digest::digest(&digest::SHA256, &req);
        // One encryption per fresh key. The listener retains only the request digest.
        key.seal_in_place_append_tag(
            aead::Nonce::assume_unique_for_key(nonce),
            aead::Aad::from(port.to_be_bytes()),
            &mut *req,
        )
        .ok()?;
        Some((
            Self {
                key,
                sealed: std::mem::take(&mut *req),
                nonce,
                destination: (Ipv4Addr::LOCALHOST, port).into(),
            },
            verifier,
        ))
    }
    pub fn send(&self, sock: &mut TcpStream) -> io::Result<()> {
        if sock.peer_addr()? != self.destination {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let mut buf = Zeroizing::new(self.sealed.clone());
        let req = self
            .key
            .open_in_place(
                aead::Nonce::assume_unique_for_key(self.nonce),
                aead::Aad::from(self.destination.port().to_be_bytes()),
                &mut buf,
            )
            .map_err(|_| io::ErrorKind::PermissionDenied)?;
        sock.write_all(req)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn rejects_wrong_endpoint_and_ciphertext() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let mut sock = TcpStream::connect(addr).unwrap();
        let (other, _) = Grant::issue(addr.port() ^ 1).unwrap();
        assert!(other.send(&mut sock).is_err());
        let (mut grant, _) = Grant::issue(addr.port()).unwrap();
        grant.sealed[0] ^= 1;
        assert!(grant.send(&mut sock).is_err());
    }
}
