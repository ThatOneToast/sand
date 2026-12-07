//! Minimal bounded Minecraft RCON transport. Credentials never implement Debug.
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
use std::time::Duration;

use anyhow::{Context, Result, ensure};

pub(crate) struct Rcon {
    pub port: u16,
    secret: String,
}

impl Rcon {
    pub fn new(game_port: u16) -> Result<Self> {
        let port = allocate_port(game_port, || {
            let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
            Ok(listener.local_addr()?.port())
        })?;
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("OS entropy unavailable"))?;
        let secret = bytes.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self { port, secret })
    }

    pub fn properties(&self) -> String {
        format!(
            "server-ip=127.0.0.1\nenable-rcon=true\nrcon.port={}\nrcon.password={}\nbroadcast-rcon-to-ops=false\n",
            self.port, self.secret
        )
    }

    /// Invoke `dispatching` only after authentication, immediately before the
    /// single command-write attempt. Errors after that callback cannot prove
    /// the command did not run; callers retain bounded load confirmation.
    pub fn reload(&self, dispatching: impl FnOnce()) -> Result<()> {
        let mut stream = self.connect()?;
        dispatching();
        write_packet(&mut stream, 2, 2, "reload")?;
        let (id, kind, _) = read_response(&mut stream)?;
        ensure!(id == 2 && kind == 0, "unexpected RCON command response");
        // Vanilla's response acknowledges dispatch, not asynchronous resource
        // validation. Never label this as successful datapack loading.
        Ok(())
    }
    fn connect(&self) -> Result<TcpStream> {
        let mut stream = TcpStream::connect_timeout(
            &SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port).into(),
            Duration::from_secs(2),
        )
        .context("cannot connect to local RCON")?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        write_packet(&mut stream, 1, 3, &self.secret)?;
        let (id, kind, _) = read_response(&mut stream)?;
        ensure!(id == 1 && kind == 2, "local RCON authentication rejected");
        Ok(stream)
    }

    pub(crate) fn console_connection(port: u16, secret: String) -> Result<ConsoleSession> {
        let stream = Self { port, secret }.connect()?;
        Ok(ConsoleSession { stream })
    }
}

pub(crate) struct ConsoleSession {
    stream: TcpStream,
}

impl ConsoleSession {
    /// Read a complete command response using a second, read-only request as
    /// the delimiter. Vanilla may split a UTF-8 response across packets.
    pub(crate) fn query(&mut self, command: &str) -> Result<String> {
        write_packet(&mut self.stream, 2, 2, command)?;
        let (id, kind, mut answer) = read_response(&mut self.stream)?;
        ensure!(id == 2 && kind == 0, "unexpected RCON command response");
        write_packet(&mut self.stream, 3, 2, "time query gametime")?;
        for _ in 0..512 {
            let (id, kind, body) = read_response(&mut self.stream)?;
            ensure!(kind == 0, "unexpected RCON response type");
            match id {
                3 => return String::from_utf8(answer).context("RCON response isn't UTF-8"),
                2 => answer.extend(body),
                _ => anyhow::bail!("unexpected RCON response identity"),
            }
            ensure!(answer.len() <= 1024 * 1024, "RCON response exceeds 1 MiB");
        }
        anyhow::bail!("RCON response has too many packets")
    }
}

#[cfg(test)]
pub(crate) fn test_console(
    mut reply: impl FnMut(&str) -> &'static str + Send + 'static,
) -> (ConsoleSession, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let worker = std::thread::spawn(move || {
        let (mut socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert_eq!(read_response(&mut socket).unwrap().0, 1);
        write_packet(&mut socket, 1, 2, "").unwrap();
        while let Ok((2, 2, command)) = read_response(&mut socket) {
            write_packet(
                &mut socket,
                2,
                0,
                reply(std::str::from_utf8(&command).unwrap()),
            )
            .unwrap();
            assert_eq!(read_response(&mut socket).unwrap().0, 3);
            write_packet(&mut socket, 3, 0, "The time is 0").unwrap();
        }
    });
    (
        Rcon::console_connection(port, "test-only".into()).unwrap(),
        worker,
    )
}

// Bounded retries also make a persistently unsuitable allocator fail clearly.
fn allocate_port(game_port: u16, mut candidate: impl FnMut() -> Result<u16>) -> Result<u16> {
    for _ in 0..32 {
        let port = candidate()?;
        if port != game_port {
            return Ok(port);
        }
    }
    anyhow::bail!("could not allocate an RCON port distinct from the game port")
}

fn write_packet(out: &mut impl Write, id: i32, kind: i32, body: &str) -> Result<()> {
    ensure!(body.len() <= 4096, "RCON request too large");
    // Vanilla's RCON reader can close the connection if it receives a length
    // prefix without the payload. Buffer the complete packet before writing.
    let mut packet = Vec::with_capacity(body.len() + 14);
    packet.extend_from_slice(&(body.len() as i32 + 10).to_le_bytes());
    packet.extend_from_slice(&id.to_le_bytes());
    packet.extend_from_slice(&kind.to_le_bytes());
    packet.extend_from_slice(body.as_bytes());
    packet.extend_from_slice(&[0, 0]);
    out.write_all(&packet)?;
    out.flush()?;
    Ok(())
}

fn read_response(input: &mut impl Read) -> Result<(i32, i32, Vec<u8>)> {
    let mut length = [0; 4];
    input.read_exact(&mut length)?;
    let length = i32::from_le_bytes(length);
    ensure!((10..=4110).contains(&length), "invalid RCON packet length");
    let mut packet = vec![0; length as usize];
    input.read_exact(&mut packet)?;
    ensure!(packet.ends_with(&[0, 0]), "invalid RCON terminator");
    Ok((
        i32::from_le_bytes(packet[..4].try_into()?),
        i32::from_le_bytes(packet[4..8].try_into()?),
        packet[8..packet.len() - 2].to_vec(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read_packet(input: &mut impl Read) -> Result<(i32, i32)> {
        read_response(input).map(|(id, kind, _)| (id, kind))
    }
    #[test]
    fn allocation_retries_game_port_collisions_and_bounds_failure() {
        let mut ports = [49152, 49152, 49153].into_iter();
        assert_eq!(
            allocate_port(49152, || Ok(ports.next().unwrap())).unwrap(),
            49153
        );
        let mut attempts = 0;
        assert!(
            allocate_port(49152, || {
                attempts += 1;
                Ok(49152)
            })
            .is_err()
        );
        assert_eq!(attempts, 32);
    }

    #[test]
    fn packet_prefix_and_payload_are_submitted_together() {
        #[derive(Default)]
        struct PacketWriter(Vec<Vec<u8>>);
        impl Write for PacketWriter {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.push(bytes.to_vec());
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let mut output = PacketWriter::default();
        write_packet(&mut output, 2, 2, "reload").unwrap();
        assert_eq!(output.0.len(), 1);
        let packet = &output.0[0];
        assert_eq!(i32::from_le_bytes(packet[..4].try_into().unwrap()), 16);
        assert_eq!(&packet[12..], b"reload\0\0");
        assert_eq!(read_packet(&mut packet.as_slice()).unwrap(), (2, 2));
    }

    #[test]
    fn rejects_truncated_oversized_and_unterminated_packets() {
        for length in [-1i32, 0, 9, 4111, i32::MAX] {
            assert!(read_packet(&mut length.to_le_bytes().as_slice()).is_err());
        }
        let mut bytes = Vec::new();
        write_packet(&mut bytes, 3, 0, "ok").unwrap();
        assert_eq!(read_packet(&mut bytes.as_slice()).unwrap(), (3, 0));
        bytes.pop();
        assert!(read_packet(&mut bytes.as_slice()).is_err());
        bytes.push(1);
        assert!(read_packet(&mut bytes.as_slice()).is_err());
    }
    #[test]
    fn inspection_reads_all_response_packets() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            assert_eq!(
                read_response(&mut socket).unwrap(),
                (1, 3, b"test-only".to_vec())
            );
            write_packet(&mut socket, 1, 2, "").unwrap();
            assert_eq!(
                read_response(&mut socket).unwrap(),
                (2, 2, b"data get entity Tester UUID".to_vec())
            );
            write_packet(&mut socket, 2, 0, "first ").unwrap();
            assert_eq!(
                read_response(&mut socket).unwrap(),
                (3, 2, b"time query gametime".to_vec())
            );
            write_packet(&mut socket, 2, 0, "second").unwrap();
            write_packet(&mut socket, 3, 0, "The time is 0").unwrap();
        });
        let mut rcon = Rcon::console_connection(port, "test-only".into()).unwrap();
        assert_eq!(
            rcon.query("data get entity Tester UUID").unwrap(),
            "first second"
        );
        worker.join().unwrap();
    }

    #[test]
    fn authentication_failure_never_sends_reload() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let port = listener.local_addr().unwrap().port();
        let worker = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            assert_eq!(read_packet(&mut socket).unwrap(), (1, 3));
            write_packet(&mut socket, -1, 2, "").unwrap();
            let mut byte = [0];
            assert_eq!(socket.read(&mut byte).unwrap(), 0);
        });
        let rcon = Rcon {
            port,
            secret: "test-only".into(),
        };
        let error = rcon
            .reload(|| panic!("authentication failure must not cross the dispatch boundary"))
            .unwrap_err()
            .to_string();
        assert!(error.contains("authentication rejected"));
        assert!(!error.contains(&rcon.secret));
        worker.join().unwrap();
    }

    #[test]
    fn credentials_are_fresh_and_server_binding_is_loopback() {
        let a = Rcon::new(25565).unwrap();
        let b = Rcon::new(25565).unwrap();
        assert!(a.secret != b.secret);
        assert_eq!(a.secret.len(), 64);
        assert!(a.properties().contains("server-ip=127.0.0.1\n"));
    }
}
