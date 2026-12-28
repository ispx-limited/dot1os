//! A controller for tests, with the broker built in.

use dot1os_management::usp::pb::{Value, Writer, fields, get};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::time::{Duration, Instant};

/// An emulated router needs longer than a program on this machine.
const SOON: Duration = Duration::from_secs(30);

/// The broker and the controller in one: it accepts the gateway's connection
/// and speaks USP down it.
pub struct Controller(TcpStream, String);

impl Controller {
    pub fn accept(broker: &TcpListener, gateway: &str) -> Controller {
        broker.set_nonblocking(true).unwrap();
        let started = Instant::now();
        let stream = loop {
            match broker.accept() {
                Ok((stream, _)) => break stream,
                Err(_) if started.elapsed() < SOON => std::thread::sleep(Duration::from_millis(2)),
                Err(error) => panic!("the gateway did not connect: {error}"),
            }
        };
        stream.set_nonblocking(false).unwrap();
        stream.set_read_timeout(Some(SOON)).unwrap();
        let mut controller = Controller(stream, gateway.into());
        assert_eq!(controller.packet().0, 0x10);
        controller.0.write_all(&[0x20, 2, 0, 0]).unwrap();
        assert_eq!(controller.packet().0, 0x82);
        controller.0.write_all(&[0x90, 3, 0, 1, 0]).unwrap();
        controller
    }

    fn packet(&mut self) -> (u8, Vec<u8>) {
        let mut byte = [0];
        self.0.read_exact(&mut byte).expect("the gateway says something");
        let kind = byte[0];
        let (mut length, mut place) = (0, 0);
        loop {
            self.0.read_exact(&mut byte).unwrap();
            length |= usize::from(byte[0] & 0x7f) << place;
            place += 7;
            if byte[0] & 0x80 == 0 {
                break;
            }
        }
        let mut body = vec![0; length];
        self.0.read_exact(&mut body).unwrap();
        (kind, body)
    }

    /// Waits until the gateway hangs up. One that hears it from us first calls again, and may
    /// do so in the last moment before it ends.
    #[allow(dead_code)]
    pub fn wait_for_the_end(mut self) {
        self.0.read_to_end(&mut Vec::new()).expect("the gateway hangs up");
    }

    /// The body of the next USP message.
    pub fn message(&mut self) -> Vec<u8> {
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
        let mut record = Writer::default();
        record.str(2, &self.1).str(3, "self::test").msg(7, |w| {
            w.bytes(2, &message.buf);
        });
        let mut body = vec![0, 1, b'x'];
        body.extend(record.buf);
        assert!(body.len() < 0x4000);
        let length = [(body.len() % 128) as u8 | 0x80, (body.len() / 128) as u8];
        self.0.write_all(&[&[0x30], &length[..], &body].concat()).unwrap();
        self.message()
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
