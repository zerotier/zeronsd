use std::{
    net::{IpAddr, SocketAddr},
    time::Duration,
};
use socket2::{Domain, Protocol, Socket, Type};
use tracing::info;

use openssl::{
    pkey::{PKey, Private},
    stack::Stack,
    x509::X509,
};
use tokio::net::{TcpListener, UdpSocket};

use trust_dns_server::server::ServerFuture;

use crate::authority::{init_catalog, ZTAuthority};

#[derive(Clone)]
pub struct Server(ZTAuthority);

impl Server {
    pub fn new(zt: ZTAuthority) -> Self {
        Self(zt)
    }

    // listener routine for TCP and UDP.
    pub async fn listen(
        self,
        ip: IpAddr,
        tcp_timeout: Duration,
        certs: Option<X509>,
        cert_chain: Option<Stack<X509>>,
        key: Option<PKey<Private>>,
    ) -> Result<(), anyhow::Error> {
        let sa = SocketAddr::new(ip, 53);

        // macOS Sequoia (Darwin 25+): mDNSResponder permanently binds *:53 as a
        // unicast DNS proxy and cannot be removed (SIP-protected). SO_REUSEPORT
        // allows this specific-IP socket to coexist with the wildcard binding;
        // BSD routing delivers packets destined for `ip` to this socket rather
        // than the wildcard. SO_REUSEPORT is harmless on Linux and other platforms.
        let domain = if ip.is_ipv4() { Domain::IPV4 } else { Domain::IPV6 };

        let udp = {
            let s = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
            s.set_reuse_port(true)?;
            s.bind(&sa.into())?;
            s.set_nonblocking(true)?;
            let std_udp: std::net::UdpSocket = s.into();
            UdpSocket::from_std(std_udp)?
        };

        let tcp = {
            let s = Socket::new(domain, Type::STREAM, Some(Protocol::TCP))?;
            s.set_reuse_port(true)?;
            s.bind(&sa.into())?;
            s.listen(128)?;
            s.set_nonblocking(true)?;
            let std_tcp: std::net::TcpListener = s.into();
            TcpListener::from_std(std_tcp)?
        };

        let mut sf = ServerFuture::new(init_catalog(self.0).await?);

        if let (Some(certs), Some(key)) = (certs.clone(), key.clone()) {
            info!("Configuring DoT Listener");
            let tls = TcpListener::bind(SocketAddr::new(ip, 853)).await?;

            match sf.register_tls_listener(tls, tcp_timeout, ((certs, cert_chain), key)) {
                Ok(_) => {}
                Err(e) => tracing::error!("Cannot start DoT listener: {}", e),
            }
        }

        sf.register_socket(udp);
        sf.register_listener(tcp, tcp_timeout);

        match sf.block_until_done().await {
            Ok(_) => Ok(()),
            Err(e) => Err(anyhow::anyhow!("{}", e)),
        }
    }
}
