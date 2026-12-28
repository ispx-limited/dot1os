//! A controller for tests, with the broker built in.

use dot1os_management::usp::pb::{Value, Writer, fields, get};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, RecvTimeoutError, channel};
use std::time::{Duration, Instant};

/// An emulated router needs longer than a program on this machine.
const SOON: Duration = Duration::from_secs(30);

/// The broker and the controller in one: it accepts the gateway's connection
/// and speaks USP down it. A thread reads what comes, and answers pings as a broker does: a
/// gateway that hears nothing for 30 s calls again, and a test may be busy for longer.
pub struct Controller(TcpStream, String, Receiver<(u8, Vec<u8>)>, VecDeque<Vec<u8>>);

impl Drop for Controller {
    fn drop(&mut self) {
        let _ = self.0.shutdown(Shutdown::Both);
    }
}

/// A message to the gateway, as the broker hands it on.
fn packet_for(gateway: &str, message: &Writer) -> Vec<u8> {
    let mut record = Writer::default();
    record.str(2, gateway).str(3, "self::test").msg(7, |w| {
        w.bytes(2, &message.buf);
    });
    let mut body = vec![0, 1, b'x'];
    body.extend(record.buf);
    assert!(body.len() < 0x4000);
    let length = [(body.len() % 128) as u8 | 0x80, (body.len() / 128) as u8];
    [&[0x30], &length[..], &body].concat()
}

/// One packet: its kind, and what is in it.
fn read(stream: &mut TcpStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut byte = [0];
    stream.read_exact(&mut byte)?;
    let kind = byte[0];
    let (mut length, mut place) = (0, 0);
    loop {
        stream.read_exact(&mut byte)?;
        length |= usize::from(byte[0] & 0x7f) << place;
        place += 7;
        if byte[0] & 0x80 == 0 {
            break;
        }
    }
    let mut body = vec![0; length];
    stream.read_exact(&mut body)?;
    Ok((kind, body))
}

impl Controller {
    pub fn accept(broker: &TcpListener, gateway: &str) -> Controller {
        Controller::accept_within(broker, gateway, SOON)
    }

    pub fn accept_within(broker: &TcpListener, gateway: &str, limit: Duration) -> Controller {
        broker.set_nonblocking(true).unwrap();
        let started = Instant::now();
        let stream = loop {
            match broker.accept() {
                Ok((stream, _)) => break stream,
                Err(_) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(2)),
                Err(error) => panic!("the gateway did not connect: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        let (mut reader, mut writer) = (stream.try_clone().unwrap(), stream.try_clone().unwrap());
        let (heard, packets) = channel();
        let gateway_name = gateway.to_string();
        std::thread::spawn(move || {
            while let Ok((kind, body)) = read(&mut reader) {
                // It asks whether we are there, after a change that could have cut it off.
                if body.windows(12).any(|part| part == b"AreYouThere!") {
                    let topic = usize::from(u16::from_be_bytes([body[0], body[1]]));
                    let id = text(&dig(&body[topic + 4..], &[7, 2, 1]), &[1]);
                    let mut message = Writer::default();
                    message.msg(1, |w| {
                        w.str(1, &id);
                    });
                    message.msg(2, |w| {
                        w.msg(2, |w| {
                            w.msg(8, |_| {});
                        });
                    });
                    if writer.write_all(&packet_for(&gateway_name, &message)).is_err() {
                        break;
                    }
                    continue;
                }
                let went =
                    if kind == 0xc0 { writer.write_all(&[0xd0, 0]).is_ok() } else { heard.send((kind, body)).is_ok() };
                if !went {
                    break;
                }
            }
        });
        let mut controller = Controller(stream, gateway.into(), packets, VecDeque::new());
        assert_eq!(controller.packet().0, 0x10);
        controller.0.write_all(&[0x20, 2, 0, 0]).unwrap();
        assert_eq!(controller.packet().0, 0x82);
        controller.0.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
        controller
    }

    fn packet(&mut self) -> (u8, Vec<u8>) {
        self.2.recv_timeout(SOON).expect("the gateway says something")
    }

    /// Waits until the gateway hangs up. One that hears it from us first calls again, and may
    /// do so in the last moment before it ends.
    #[allow(dead_code)]
    pub fn wait_for_the_end(self) {
        let started = Instant::now();
        while self.2.recv_timeout(SOON) != Err(RecvTimeoutError::Disconnected) {
            assert!(started.elapsed() < SOON, "the gateway does not hang up");
        }
    }

    /// The body of the next USP message.
    pub fn message(&mut self) -> Vec<u8> {
        self.3.pop_front().unwrap_or_else(|| self.next())
    }

    fn next(&mut self) -> Vec<u8> {
        loop {
            let (kind, body) = self.packet();
            if kind & 0xf0 == 0x30 {
                let topic = usize::from(u16::from_be_bytes([body[0], body[1]]));
                return dig(&body[topic + 4..], &[7, 2, 2]);
            }
        }
    }

    pub fn ask(&mut self, field: u32, build: impl FnOnce(&mut Writer)) -> Vec<u8> {
        let mut message = Writer::default();
        message.msg(1, |w| {
            w.str(1, "ask");
        });
        message.msg(2, |w| {
            w.msg(1, |w| {
                w.msg(field, build);
            });
        });
        self.0.write_all(&packet_for(&self.1, &message)).unwrap();
        // What it tells by itself in the meantime is kept for `message`.
        loop {
            let body = self.next();
            if get(&fields(&body).unwrap(), 1).is_none() {
                return body;
            }
            self.3.push_back(body);
        }
    }

    pub fn set(&mut self, name: &str, value: &str) -> Vec<u8> {
        self.ask(4, |w| {
            w.msg(2, |w| {
                w.str(1, "Device.DeviceInfo.").msg(2, |w| {
                    w.str(1, name).str(2, value);
                });
            });
        })
    }

    // Only the tests of whole images use these two.
    /// Adds rows, all in one request. A table is without `Device.` before it.
    #[allow(dead_code)]
    pub fn add(&mut self, rows: &[(String, Vec<(&str, String)>)]) -> Vec<u8> {
        self.ask(5, |w| {
            for (table, values) in rows {
                w.msg(2, |w| {
                    w.str(1, &format!("Device.{table}"));
                    for (name, value) in values {
                        w.msg(2, |w| {
                            w.str(1, name).str(2, value).bool(3, true);
                        });
                    }
                });
            }
        })
    }

    #[allow(dead_code)]
    pub fn delete(&mut self, row: &str) -> Vec<u8> {
        self.ask(6, |w| {
            w.str(2, row);
        })
    }

    pub fn read(&mut self, path: &str) -> String {
        let answer = self.ask(1, |w| {
            w.str(1, path);
        });
        text(&answer, &[2, 1, 1, 4, 2, 2])
    }
}

pub fn dig(bytes: &[u8], trail: &[u32]) -> Vec<u8> {
    let step = |bytes: Vec<u8>, number: &u32| {
        let found = fields(&bytes).unwrap();
        get(&found, *number).unwrap_or(Value::Bytes(&[])).bytes().to_vec()
    };
    trail.iter().fold(bytes.to_vec(), step)
}

pub fn text(bytes: &[u8], trail: &[u32]) -> String {
    String::from_utf8(dig(bytes, trail)).unwrap()
}
