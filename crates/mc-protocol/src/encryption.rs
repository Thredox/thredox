use crate::error::ProtocolError;
use aes::Aes128;
use cfb8::cipher::inout::InOutBuf;
use cfb8::cipher::{BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use num_bigint::BigInt;
use rsa::pkcs1v15::SigningKey;
use rsa::pkcs8::EncodePublicKey;
use rsa::sha2::Sha256;
use rsa::signature::{SignatureEncoding, Signer};
use rsa::PrivateKey;
use sha1::{Digest, Sha1};

type Aes128Cfb8Enc = cfb8::Encryptor<Aes128>;
type Aes128Cfb8Dec = cfb8::Decryptor<Aes128>;

/// State-maintaining AES-128/CFB8 encryptor for client outbound traffic.
pub struct Aes128Cfb8Encryptor {
    cipher: Aes128Cfb8Enc,
}

impl Aes128Cfb8Encryptor {
    pub fn new(key: &[u8; 16], iv: &[u8; 16]) -> Self {
        Self {
            cipher: Aes128Cfb8Enc::new(key.into(), iv.into()),
        }
    }

    pub fn encrypt(&mut self, data: &mut [u8]) {
        let inout = InOutBuf::from(&mut data[..]);
        let (blocks, tail) = inout.into_chunks();
        debug_assert_eq!(tail.len(), 0);
        self.cipher.encrypt_blocks_inout_mut(blocks);
    }
}

/// State-maintaining AES-128/CFB8 decryptor for client inbound traffic.
pub struct Aes128Cfb8Decryptor {
    cipher: Aes128Cfb8Dec,
}

impl Aes128Cfb8Decryptor {
    pub fn new(key: &[u8; 16], iv: &[u8; 16]) -> Self {
        Self {
            cipher: Aes128Cfb8Dec::new(key.into(), iv.into()),
        }
    }

    pub fn decrypt(&mut self, data: &mut [u8]) {
        let inout = InOutBuf::from(&mut data[..]);
        let (blocks, tail) = inout.into_chunks();
        debug_assert_eq!(tail.len(), 0);
        self.cipher.decrypt_blocks_inout_mut(blocks);
    }
}

/// RSA-1024 key manager for proxy online-mode authentication.
pub struct RsaKeyManager {
    private_key: PrivateKey,
    public_key_der: Vec<u8>,
}

impl RsaKeyManager {
    /// Generates a new 1024-bit RSA key pair.
    pub fn generate() -> Result<Self, ProtocolError> {
        let mut rng = getrandom::SysRng;
        let private_key =
            PrivateKey::new(&mut rng, 1024).map_err(|e| ProtocolError::RsaError(e.to_string()))?;
        let public_key = private_key.to_public_key();
        let public_key_der = public_key
            .to_public_key_der()
            .map_err(|e| ProtocolError::RsaError(e.to_string()))?
            .as_bytes()
            .to_vec();

        Ok(Self {
            private_key,
            public_key_der,
        })
    }

    /// Returns ASN.1 DER (X.509 SubjectPublicKeyInfo) encoded public key.
    pub fn public_key_der(&self) -> &[u8] {
        &self.public_key_der
    }

    /// Decrypts RSA-encrypted ciphertext using PKCS#1 v1.5 padding.
    pub fn decrypt(&self, ciphertext: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        self.private_key
            .pkcs1v15_decrypt(ciphertext)
            .map_err(|e| ProtocolError::RsaError(e.to_string()))
    }

    /// Signs arbitrary bytes using RSASSA-PKCS1-v1_5 with SHA-256 (`SHA256withRSA`).
    pub fn sign_pkcs1v15_sha256(&self, data: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        let signing_key = SigningKey::<Sha256>::new(self.private_key.clone());
        let signature = signing_key
            .try_sign(data)
            .map_err(|e| ProtocolError::RsaError(e.to_string()))?;
        Ok(signature.to_bytes().to_vec())
    }

    /// Signs arbitrary bytes using RSASSA-PKCS1-v1_5 with SHA-1 (`SHA1withRSA`).
    pub fn sign_pkcs1v15_sha1(&self, data: &[u8]) -> Result<Vec<u8>, ProtocolError> {
        let signing_key = SigningKey::<Sha1>::new(self.private_key.clone());
        let signature = signing_key
            .try_sign(data)
            .map_err(|e| ProtocolError::RsaError(e.to_string()))?;
        Ok(signature.to_bytes().to_vec())
    }
}

/// Computes Minecraft's two's-complement SHA-1 hex digest of
/// `server_id + shared_secret + public_key_der` (negative hashes prefixed with `-`).
pub fn minecraft_sha1_digest(
    server_id: &str,
    shared_secret: &[u8],
    public_key_der: &[u8],
) -> String {
    let mut hasher = Sha1::new();
    hasher.update(server_id.as_bytes());
    hasher.update(shared_secret);
    hasher.update(public_key_der);
    let result = hasher.finalize();

    let big_int = BigInt::from_signed_bytes_be(&result);
    big_int.to_str_radix(16)
}
