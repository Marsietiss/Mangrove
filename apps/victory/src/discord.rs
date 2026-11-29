//! Native Discord activity over the desktop client's local RPC pipe.

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub(crate) fn start() {
    let Some(id) = std::env::var("VICTORY_DISCORD_APP_ID")
        .ok()
        .and_then(|id| id.trim().parse::<u64>().ok())
        .filter(|id| *id != 0)
    else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("victory-discord".into())
        .spawn(move || {
            let started = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            loop {
                let pipe = (0..10).find_map(|index| {
                    OpenOptions::new()
                        .read(true)
                        .write(true)
                        .open(format!(r"\\.\pipe\discord-ipc-{index}"))
                        .ok()
                });
                if let Some(pipe) = pipe {
                    let _ = presence(pipe, id, std::process::id(), started);
                }
                std::thread::sleep(Duration::from_secs(5));
            }
        });
}

fn presence(mut pipe: impl Read + Write, id: u64, pid: u32, started: u64) -> io::Result<()> {
    let handshake = format!(r#"{{"v":1,"client_id":"{id}"}}"#);
    send(&mut pipe, 0, handshake.as_bytes())?;
    let (opcode, _) = receive(&mut pipe)?;
    if opcode != 1 {
        return Ok(());
    }

    let activity = format!(
        r#"{{"cmd":"SET_ACTIVITY","args":{{"pid":{pid},"activity":{{"type":0,"timestamps":{{"start":{started}}}}}}},"nonce":"victory-activity"}}"#
    );
    send(&mut pipe, 1, activity.as_bytes())?;
    loop {
        match receive(&mut pipe)? {
            (2, _) => return Ok(()),
            (3, payload) => send(&mut pipe, 4, &payload)?,
            _ => {}
        }
    }
}

fn send(pipe: &mut impl Write, opcode: u32, payload: &[u8]) -> io::Result<()> {
    let mut frame = Vec::with_capacity(8 + payload.len());
    frame.extend_from_slice(&opcode.to_le_bytes());
    frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    frame.extend_from_slice(payload);
    pipe.write_all(&frame)
}

fn receive(pipe: &mut impl Read) -> io::Result<(u32, Vec<u8>)> {
    let mut opcode = [0; 4];
    let mut length = [0; 4];
    pipe.read_exact(&mut opcode)?;
    pipe.read_exact(&mut length)?;
    let length = u32::from_le_bytes(length) as usize;
    if length > 1024 * 1024 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Discord RPC frame too large",
        ));
    }
    let mut payload = vec![0; length];
    pipe.read_exact(&mut payload)?;
    Ok((u32::from_le_bytes(opcode), payload))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn presence_sends_handshake_activity_and_pong() {
        struct Pipe {
            incoming: Cursor<Vec<u8>>,
            outgoing: Vec<u8>,
        }

        impl Read for Pipe {
            fn read(&mut self, data: &mut [u8]) -> io::Result<usize> {
                self.incoming.read(data)
            }
        }

        impl Write for Pipe {
            fn write(&mut self, data: &[u8]) -> io::Result<usize> {
                self.outgoing.write(data)
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let mut incoming = Vec::new();
        send(&mut incoming, 1, br#"{"evt":"READY"}"#).unwrap();
        send(&mut incoming, 3, b"ping").unwrap();
        send(&mut incoming, 2, b"").unwrap();
        let mut pipe = Pipe {
            incoming: Cursor::new(incoming),
            outgoing: Vec::new(),
        };
        presence(&mut pipe, 123, 456, 789).unwrap();

        let mut outgoing = Cursor::new(pipe.outgoing);
        assert_eq!(
            receive(&mut outgoing).unwrap(),
            (0, br#"{"v":1,"client_id":"123"}"#.to_vec())
        );
        assert_eq!(
            receive(&mut outgoing).unwrap(),
            (1, br#"{"cmd":"SET_ACTIVITY","args":{"pid":456,"activity":{"type":0,"timestamps":{"start":789}}},"nonce":"victory-activity"}"#.to_vec())
        );
        assert_eq!(receive(&mut outgoing).unwrap(), (4, b"ping".to_vec()));
    }
}
