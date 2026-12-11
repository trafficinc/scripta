//! Maintained SMTP protocol engine with bounded I/O and cancellable DNS/TLS.
use super::{Check, Encoded, MailConfig, TlsMode, error};
use mail_send::{SmtpClient, smtp::message::Parameters};
use rustls::pki_types::{CertificateDer, pem::PemObject};
use scr_runtime::NativeResult;
use std::{
    cell::Cell,
    io,
    net::{IpAddr, SocketAddr},
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};
use tokio::{
    io::{AsyncRead, AsyncWrite, ReadBuf},
    net::TcpStream,
};

pub(super) fn roots(pem: Option<&str>) -> NativeResult<rustls::RootCertStore> {
    let mut roots = rustls::RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    if let Some(pem) = pem {
        let mut count = 0;
        for cert in CertificateDer::pem_slice_iter(pem.as_bytes()) {
            roots
                .add(cert.map_err(|_| error("MAIL_CONFIG"))?)
                .map_err(|_| error("MAIL_CONFIG"))?;
            count += 1;
        }
        if count == 0 {
            return Err(error("MAIL_CONFIG"));
        }
    }
    Ok(roots)
}

// A whole transaction has a bounded response budget, including multiline replies.
// Poll-sized writes keep cancellation responsive during large DATA transfers.
struct Bounded<T> {
    stream: T,
    remaining: usize,
    deadline: std::time::Instant,
    cancellation: Option<Arc<std::sync::atomic::AtomicBool>>,
}
impl<T> Bounded<T> {
    fn checkpoint(&self) -> io::Result<()> {
        if self
            .cancellation
            .as_ref()
            .is_some_and(|c| c.load(std::sync::atomic::Ordering::Relaxed))
            || std::time::Instant::now() >= self.deadline
        {
            Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "mail operation stopped",
            ))
        } else {
            Ok(())
        }
    }
}
impl<T: AsyncRead + Unpin> AsyncRead for Bounded<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if let Err(e) = self.checkpoint() {
            return Poll::Ready(Err(e));
        }
        if self.remaining == 0 {
            return Poll::Ready(Err(io::Error::new(
                io::ErrorKind::FileTooLarge,
                "SMTP response limit",
            )));
        }
        let mut scratch = [0; 1024];
        let n = self.remaining.min(buf.remaining()).min(scratch.len());
        let mut target = ReadBuf::new(&mut scratch[..n]);
        match Pin::new(&mut self.stream).poll_read(cx, &mut target) {
            Poll::Ready(Ok(())) => {
                let n = target.filled().len();
                buf.put_slice(target.filled());
                self.remaining -= n;
                Poll::Ready(Ok(()))
            }
            other => other,
        }
    }
}
impl<T: AsyncWrite + Unpin> AsyncWrite for Bounded<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        if let Err(e) = self.checkpoint() {
            return Poll::Ready(Err(e));
        }
        Pin::new(&mut self.stream).poll_write(cx, &buf[..buf.len().min(8192)])
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}
fn failure(e: mail_send::Error, data: bool) -> scr_runtime::NativeError {
    if matches!(e,mail_send::Error::Io(ref e) if e.kind()==io::ErrorKind::FileTooLarge) {
        return error(if data {
            "MAIL_UNCERTAIN"
        } else {
            "MAIL_OUTPUT_LIMIT"
        });
    }
    if matches!(e,mail_send::Error::UnexpectedReply(ref r) if r.code/100==4 || r.code/100==5) {
        error("MAIL_REJECTED")
    } else {
        error(if data {
            "MAIL_UNCERTAIN"
        } else {
            "MAIL_TRANSPORT"
        })
    }
}
async fn delivery<T: AsyncRead + AsyncWrite + Unpin>(
    mut client: SmtpClient<Bounded<T>>,
    message: &Encoded,
    data: &Cell<bool>,
) -> NativeResult<()> {
    client
        .ehlo("scripta.invalid")
        .await
        .map_err(|e| failure(e, false))?;
    client
        .mail_from(&message.sender, &Parameters::default())
        .await
        .map_err(|e| failure(e, false))?;
    for recipient in &message.recipients {
        client
            .rcpt_to(recipient, &Parameters::default())
            .await
            .map_err(|e| failure(e, false))?;
    }
    // Separate the engine's DATA handshake from body transmission so a lost
    // connection before 354 is known not to have submitted message data.
    let ready = client
        .cmd(b"DATA\r\n")
        .await
        .map_err(|e| failure(e, false))?;
    if ready.code != 354 {
        return Err(error(if matches!(ready.code / 100, 4 | 5) {
            "MAIL_REJECTED"
        } else {
            "MAIL_TRANSPORT"
        }));
    }
    data.set(true);
    client
        .write_message(&message.bytes)
        .await
        .map_err(|e| failure(e.into(), true))?;
    let accepted = client.read().await.map_err(|e| failure(e, true))?;
    if accepted.code / 100 != 2 {
        return Err(error(if matches!(accepted.code / 100, 4 | 5) {
            "MAIL_REJECTED"
        } else {
            "MAIL_UNCERTAIN"
        }));
    }
    // A confirmed 250 is success even if a subsequent QUIT would fail. Drop closes
    // this unpooled connection; no background task or automatic retry is retained.
    Ok(())
}
async fn transaction(
    config: &MailConfig,
    message: &Encoded,
    data: &Cell<bool>,
    check: &Check<'_, '_>,
) -> NativeResult<()> {
    let host = config.smtp_host.as_ref().unwrap();
    let address = if let Ok(ip) = host.parse::<IpAddr>() {
        SocketAddr::new(ip, config.smtp_port)
    } else {
        // Async DNS avoids an uncancellable OS getaddrinfo worker. Resolver tasks are
        // confined to this invocation's runtime and are dropped with it.
        let resolver = hickory_resolver::Resolver::builder_tokio()
            .map_err(|_| error("MAIL_TRANSPORT"))?
            .build()
            .map_err(|_| error("MAIL_TRANSPORT"))?;
        let lookup = resolver
            .lookup_ip(host.as_str())
            .await
            .map_err(|_| error("MAIL_TRANSPORT"))?;
        SocketAddr::new(
            lookup
                .iter()
                .next()
                .ok_or_else(|| error("MAIL_TRANSPORT"))?,
            config.smtp_port,
        )
    };
    if config.smtp_tls == TlsMode::Plain && !address.ip().is_loopback() {
        return Err(error("MAIL_TLS"));
    }
    let stream = TcpStream::connect(address)
        .await
        .map_err(|_| error("MAIL_TRANSPORT"))?;
    let timeout = std::time::Duration::from_millis(config.timeout_ms);
    let mut client = SmtpClient {
        stream: Bounded {
            stream,
            remaining: config.max_output_bytes,
            deadline: check.deadline,
            cancellation: check.context.cancellation.clone(),
        },
        timeout,
    };
    let connector = tokio_rustls::TlsConnector::from(Arc::new(
        rustls::ClientConfig::builder()
            .with_root_certificates(roots(config.trusted_ca_pem.as_deref())?)
            .with_no_client_auth(),
    ));
    let name =
        rustls::pki_types::ServerName::try_from(host.clone()).map_err(|_| error("MAIL_CONFIG"))?;
    if config.smtp_tls == TlsMode::Tls {
        let stream = connector
            .connect(name, client.stream)
            .await
            .map_err(|_| error("MAIL_TLS"))?;
        let mut client = SmtpClient {
            stream: Bounded {
                stream,
                remaining: config.max_output_bytes,
                deadline: check.deadline,
                cancellation: check.context.cancellation.clone(),
            },
            timeout,
        };
        if client.read().await.map_err(|e| failure(e, false))?.code != 220 {
            return Err(error("MAIL_TRANSPORT"));
        }
        delivery(client, message, data).await
    } else {
        if client.read().await.map_err(|e| failure(e, false))?.code != 220 {
            return Err(error("MAIL_TRANSPORT"));
        }
        if config.smtp_tls == TlsMode::Starttls {
            let ehlo = client
                .ehlo("scripta.invalid")
                .await
                .map_err(|e| failure(e, false))?;
            if !ehlo.has_capability(smtp_proto::EXT_START_TLS) {
                return Err(error("MAIL_TLS"));
            }
            if client
                .cmd(b"STARTTLS\r\n")
                .await
                .map_err(|_| error("MAIL_TLS"))?
                .code
                != 220
            {
                return Err(error("MAIL_TLS"));
            }
            let stream = connector
                .connect(name, client.stream)
                .await
                .map_err(|_| error("MAIL_TLS"))?;
            delivery(
                SmtpClient {
                    stream: Bounded {
                        stream,
                        remaining: config.max_output_bytes,
                        deadline: check.deadline,
                        cancellation: check.context.cancellation.clone(),
                    },
                    timeout,
                },
                message,
                data,
            )
            .await
        } else {
            delivery(client, message, data).await
        }
    }
}
pub(super) fn submit(
    config: &MailConfig,
    message: &Encoded,
    check: &Check<'_, '_>,
) -> NativeResult<()> {
    if tokio::runtime::Handle::try_current().is_ok() {
        return Err(error("MAIL_ASYNC_CONTEXT"));
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|_| error("MAIL_TRANSPORT"))?;
    let data = Cell::new(false);
    let result=runtime.block_on(async {
  let operation=transaction(config,message,&data,check);tokio::pin!(operation);
  let mut tick=tokio::time::interval(std::time::Duration::from_millis(5));
  loop {tokio::select! {
   result=&mut operation=>{check.context.check_cancelled()?;return result;},
   _=tick.tick()=>{check.context.check_cancelled()?;if std::time::Instant::now()>=check.deadline{return Err(error(if data.get(){"MAIL_UNCERTAIN"}else{"MAIL_TIMEOUT"}));}},
  }}
 });
    check.context.check_cancelled()?;
    if result
        .as_ref()
        .is_err_and(|e| e.message.starts_with("MAIL_TRANSPORT"))
        && std::time::Instant::now() >= check.deadline
    {
        return Err(error(if data.get() {
            "MAIL_UNCERTAIN"
        } else {
            "MAIL_TIMEOUT"
        }));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trusted_ca_bundles_reject_malformed_certificates_without_falling_back() {
        let generated = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let certificate = generated.cert.pem();
        let public_roots = roots(None).unwrap().len();
        let bundle = format!("{}{}", generated.key_pair.serialize_pem(), certificate);
        assert_eq!(roots(Some(&bundle)).unwrap().len(), public_roots + 1);
        for pem in [
            String::new(),
            generated.key_pair.serialize_pem(),
            "-----BEGIN CERTIFICATE-----\n!invalid!\n-----END CERTIFICATE-----\n".into(),
            format!(
                "{certificate}-----BEGIN CERTIFICATE-----\n!invalid!\n-----END CERTIFICATE-----\n"
            ),
            format!("{certificate}-----BEGIN CERTIFICATE-----\n"),
        ] {
            let failure = roots(Some(&pem)).unwrap_err();
            assert_eq!(failure.kind, "MailError");
            assert!(failure.message.starts_with("MAIL_CONFIG"));
            assert!(!failure.message.contains("!invalid!"));
        }
    }
}
