// Copyright (c) 2025 DFlexy · https://github.com/DFlexy

//! UDP por um proxy SOCKS5 (UDP ASSOCIATE), como o PySocks faz no Python para os trackers.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

pub struct SocksProxy {
    pub host: String,
    pub port: u16,
    pub user: Option<String>,
    pub pass: Option<String>,
}

/// Canal UDP aberto no proxy. A conexão TCP de controle precisa ficar aberta enquanto o canal é usado.
pub struct SocksUdp {
    _control: TcpStream,
    socket: UdpSocket,
    relay: SocketAddr,
}

const TIMEOUT: Duration = Duration::from_secs(5);

async fn read_exact(stream: &mut TcpStream, buf: &mut [u8]) -> std::io::Result<()> {
    tokio::time::timeout(TIMEOUT, stream.read_exact(buf))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "timeout no proxy SOCKS5"))?
        .map(|_| ())
}

fn proto_error(msg: &str) -> std::io::Error {
    std::io::Error::other(msg.to_string())
}

impl SocksUdp {
    pub async fn open(proxy: &SocksProxy) -> std::io::Result<Self> {
        let mut control = tokio::time::timeout(TIMEOUT, TcpStream::connect((proxy.host.as_str(), proxy.port)))
            .await
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "timeout conectando ao proxy"))??;

        let with_auth = proxy.user.is_some() && proxy.pass.is_some();
        let greeting: &[u8] = if with_auth { &[5, 2, 0, 2] } else { &[5, 1, 0] };
        control.write_all(greeting).await?;
        let mut reply = [0u8; 2];
        read_exact(&mut control, &mut reply).await?;
        match reply {
            [5, 0] => {}
            [5, 2] if with_auth => {
                let user = proxy.user.as_deref().unwrap_or("").as_bytes();
                let pass = proxy.pass.as_deref().unwrap_or("").as_bytes();
                let mut auth = vec![1, user.len() as u8];
                auth.extend_from_slice(user);
                auth.push(pass.len() as u8);
                auth.extend_from_slice(pass);
                control.write_all(&auth).await?;
                let mut status = [0u8; 2];
                read_exact(&mut control, &mut status).await?;
                if status[1] != 0 {
                    return Err(proto_error("autenticação SOCKS5 recusada"));
                }
            }
            _ => return Err(proto_error("proxy SOCKS5 recusou o método")),
        }

        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).await?;
        let local_port = socket.local_addr()?.port();
        let mut request = vec![5, 3, 0, 1, 0, 0, 0, 0];
        request.extend_from_slice(&local_port.to_be_bytes());
        control.write_all(&request).await?;

        let mut head = [0u8; 4];
        read_exact(&mut control, &mut head).await?;
        if head[1] != 0 {
            return Err(proto_error("UDP ASSOCIATE recusado pelo proxy"));
        }
        let ip: IpAddr = match head[3] {
            1 => {
                let mut b = [0u8; 4];
                read_exact(&mut control, &mut b).await?;
                IpAddr::from(b)
            }
            4 => {
                let mut b = [0u8; 16];
                read_exact(&mut control, &mut b).await?;
                IpAddr::from(b)
            }
            3 => {
                let mut len = [0u8; 1];
                read_exact(&mut control, &mut len).await?;
                let mut name = vec![0u8; len[0] as usize];
                read_exact(&mut control, &mut name).await?;
                let name = String::from_utf8_lossy(&name).into_owned();
                let mut addrs = tokio::net::lookup_host((name.as_str(), 0)).await?;
                let ip = addrs.next().map(|a| a.ip());
                ip.ok_or_else(|| proto_error("endereço do relay inválido"))?
            }
            _ => return Err(proto_error("tipo de endereço inválido")),
        };
        let mut port = [0u8; 2];
        read_exact(&mut control, &mut port).await?;
        let mut relay = SocketAddr::new(ip, u16::from_be_bytes(port));
        // Relay "0.0.0.0": usa o endereço do próprio proxy.
        if relay.ip().is_unspecified() {
            relay.set_ip(control.peer_addr()?.ip());
        }
        Ok(Self { _control: control, socket, relay })
    }

    pub async fn send_to(&self, data: &[u8], host: &str, port: u16) -> std::io::Result<()> {
        let mut packet = vec![0, 0, 0, 3, host.len().min(255) as u8];
        packet.extend_from_slice(&host.as_bytes()[..host.len().min(255)]);
        packet.extend_from_slice(&port.to_be_bytes());
        packet.extend_from_slice(data);
        self.socket.send_to(&packet, self.relay).await.map(|_| ())
    }

    /// Recebe um datagrama já sem o cabeçalho SOCKS.
    pub async fn recv(&self, buf: &mut Vec<u8>) -> std::io::Result<usize> {
        let mut raw = vec![0u8; 2048];
        let n = self.socket.recv(&mut raw).await?;
        let raw = &raw[..n];
        let header = match raw.get(3) {
            Some(1) => 10,
            Some(4) => 22,
            Some(3) => 7 + *raw.get(4).unwrap_or(&0) as usize,
            _ => return Err(proto_error("datagrama SOCKS inválido")),
        };
        let payload = raw.get(header..).unwrap_or(&[]);
        buf.clear();
        buf.extend_from_slice(payload);
        Ok(payload.len())
    }
}
