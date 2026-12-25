use bytes::BytesMut;
use mc_protocol::{Aes128Cfb8Decryptor, Aes128Cfb8Encryptor};
use pin_project_lite::pin_project;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// Maximum encrypted bytes buffered while waiting on a stalled downstream writer (8 MiB Slowloris cap).
pub const MAX_ENCRYPTED_WRITE_BUFFER: usize = 8 * 1024 * 1024;

pin_project! {
    /// Transparent duplex stream wrapper supporting optional runtime transition to AES-128/CFB8 encryption.
    pub struct DynamicStream<S> {
        #[pin]
        inner: S,
        cipher: Option<(Aes128Cfb8Encryptor, Aes128Cfb8Decryptor)>,
        write_buf: BytesMut,
        scratch_buf: Vec<u8>,
    }
}

impl<S> DynamicStream<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner,
            cipher: None,
            write_buf: BytesMut::new(),
            scratch_buf: Vec::new(),
        }
    }

    /// Activates duplex AES-128/CFB8 stream encryption.
    pub fn enable_encryption(&mut self, key: &[u8; 16]) {
        self.cipher = Some((
            Aes128Cfb8Encryptor::new(key, key),
            Aes128Cfb8Decryptor::new(key, key),
        ));
    }

    pub fn is_encrypted(&self) -> bool {
        self.cipher.is_some()
    }

    /// Returns the number of encrypted bytes currently queued in the pending write buffer.
    pub fn buffered_write_len(&self) -> usize {
        self.write_buf.len()
    }

    pub fn get_ref(&self) -> &S {
        &self.inner
    }

    pub fn get_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    pub fn into_inner(self) -> S {
        self.inner
    }
}

impl<S: AsyncWrite> DynamicStream<S> {
    fn poll_flush_write_buf(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        while !self.write_buf.is_empty() {
            let this = self.as_mut().project();
            match this.inner.poll_write(cx, this.write_buf) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "encrypted stream write returned zero bytes",
                    )));
                }
                Poll::Ready(Ok(n)) => {
                    let _ = self.as_mut().project().write_buf.split_to(n);
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => {
                    if self.write_buf.len() > MAX_ENCRYPTED_WRITE_BUFFER {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "encrypted write buffer exceeded maximum limit",
                        )));
                    }
                    return Poll::Pending;
                }
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl<S: AsyncRead> AsyncRead for DynamicStream<S> {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.project();
        let filled_before = buf.filled().len();

        match this.inner.poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                let filled_after = buf.filled().len();
                if let Some((_, decryptor)) = this.cipher {
                    if filled_after > filled_before {
                        let newly_read = &mut buf.filled_mut()[filled_before..filled_after];
                        decryptor.decrypt(newly_read);
                    }
                }
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}

impl<S: AsyncWrite> AsyncWrite for DynamicStream<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        // Plaintext mode (no encryption active)
        if self.cipher.is_none() {
            return self.project().inner.poll_write(cx, buf);
        }

        // 1. Flush any leftover encrypted bytes first
        match self.as_mut().poll_flush_write_buf(cx) {
            Poll::Ready(Ok(())) => {}
            Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
            Poll::Pending => {
                if buf.is_empty() {
                    return Poll::Pending;
                }
                if self.write_buf.len().saturating_add(buf.len()) > MAX_ENCRYPTED_WRITE_BUFFER {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "encrypted write buffer exceeded maximum limit",
                    )));
                }
                let this = self.as_mut().project();
                let start = this.write_buf.len();
                this.write_buf.extend_from_slice(buf);
                if let Some((encryptor, _)) = this.cipher {
                    encryptor.encrypt(&mut this.write_buf[start..]);
                }
                return Poll::Ready(Ok(buf.len()));
            }
        }

        if buf.is_empty() {
            return Poll::Ready(Ok(0));
        }

        // 2. Encrypt input buffer once using reusable scratch buffer
        let this = self.as_mut().project();
        this.scratch_buf.clear();
        this.scratch_buf.extend_from_slice(buf);
        if let Some((encryptor, _)) = this.cipher {
            encryptor.encrypt(this.scratch_buf);
        }

        let mut offset = 0usize;
        while offset < self.scratch_buf.len() {
            let this = self.as_mut().project();
            match this.inner.poll_write(cx, &this.scratch_buf[offset..]) {
                Poll::Ready(Ok(0)) => {
                    return Poll::Ready(Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "encrypted stream write returned zero bytes",
                    )));
                }
                Poll::Ready(Ok(n)) => {
                    offset = offset.saturating_add(n);
                }
                Poll::Ready(Err(e)) => return Poll::Ready(Err(e)),
                Poll::Pending => {
                    let remaining = &this.scratch_buf[offset..];
                    if this.write_buf.len().saturating_add(remaining.len())
                        > MAX_ENCRYPTED_WRITE_BUFFER
                    {
                        return Poll::Ready(Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "encrypted write buffer exceeded maximum limit",
                        )));
                    }
                    this.write_buf.extend_from_slice(remaining);
                    return Poll::Ready(Ok(buf.len()));
                }
            }
        }

        Poll::Ready(Ok(buf.len()))
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.cipher.is_none() {
            return self.project().inner.poll_flush(cx);
        }

        match self.as_mut().poll_flush_write_buf(cx) {
            Poll::Ready(Ok(())) => self.project().inner.poll_flush(cx),
            other => other,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.cipher.is_none() {
            return self.project().inner.poll_shutdown(cx);
        }

        match self.as_mut().poll_flush_write_buf(cx) {
            Poll::Ready(Ok(())) => self.project().inner.poll_shutdown(cx),
            other => other,
        }
    }
}
