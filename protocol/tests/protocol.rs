use protocol::types::flags;
use protocol::{
    cobs, crc16_ccitt_false, Accept, Backend, CobsError, Coord, Dedupe, Easing, Kind, Message,
    Packet, ProtocolError, Status, StatusReport, StreamParser, Swipe, TerminalStatus, DELIMITER,
    HEADER_LEN, MAX_ENCODED_FRAME_LEN, MAX_FRAME_LEN, MAX_PAYLOAD, MAX_WIRE_FRAME_LEN, VERSION,
};

fn c(value: u16) -> Coord {
    Coord::new(value).unwrap()
}

fn sample_packets() -> Vec<Packet> {
    vec![
        Packet::tap(0x01020304, c(100), c(200), 40),
        Packet::hold(0x11121314, c(32767), c(0), 900),
        Packet::swipe(
            0x21222324,
            Swipe {
                x1: c(1),
                y1: c(2),
                x2: c(3),
                y2: c(4),
                duration_ms: 500,
                steps: 30,
                easing: Easing::EaseInOut,
            },
        ),
        Packet::down(0x31323334, 0xA1B2C3D4, c(1000), c(2000)),
        Packet::up(0x41424344, 0xA1B2C3D4),
        Packet::abort(0x51525354),
        Packet::release(0x61626364),
        Packet::set_backend(0x71727374, Backend::BleHogp),
        Packet::ping(0x81828384, 0xDEADBEEF),
        Packet::ack(0x91929394, Status::Busy, 0x12345678),
        Packet::event(0xA1A2A3A4, TerminalStatus::Failed, 7),
        Packet::status(
            0xB1B2B3B4,
            StatusReport {
                status: Status::InProgress,
                active_seq: 0xCAFEBABE,
                backend: Backend::UsbOtg,
                active_session: 0x0BADF00D,
            },
        ),
        Packet::move_to(0xC1C2C3C4, 0xA1B2C3D4, c(1234), c(5678)),
    ]
}

fn encoded_frame(packet: &Packet) -> Vec<u8> {
    let mut buf = [0u8; MAX_FRAME_LEN];
    let len = packet.encode_frame(&mut buf).unwrap();
    buf[..len].to_vec()
}

fn parse_bytes(parser: &mut StreamParser, bytes: &[u8]) -> Vec<Result<Packet, ProtocolError>> {
    parser.push(bytes)
}

#[test]
fn payload_layouts_are_exact_little_endian() {
    // Tap: x=0x0102, y=0x0304, duration=0x05060708.
    let tap = Packet::tap(1, c(0x0102), c(0x0304), 0x05060708);
    assert_eq!(
        tap.payload(),
        &[0x02, 0x01, 0x04, 0x03, 0x08, 0x07, 0x06, 0x05]
    );

    // Hold: x=32767, y=0, duration=900.
    let hold = Packet::hold(2, c(32767), c(0), 900);
    assert_eq!(hold.payload(), &[0xFF, 0x7F, 0x00, 0x00, 0x84, 0x03, 0x00, 0x00]);

    // Swipe: 1,2 -> 3,4, duration 500, steps 30, EaseInOut (3).
    let swipe = Packet::swipe(
        3,
        Swipe {
            x1: c(1),
            y1: c(2),
            x2: c(3),
            y2: c(4),
            duration_ms: 500,
            steps: 30,
            easing: Easing::EaseInOut,
        },
    );
    assert_eq!(
        swipe.payload(),
        &[
            0x01, 0x00, 0x02, 0x00, 0x03, 0x00, 0x04, 0x00, 0xF4, 0x01, 0x00, 0x00, 0x1E, 0x00,
            0x03
        ]
    );

    // Down: session 0xA1B2C3D4, x=1000, y=2000.
    let down = Packet::down(4, 0xA1B2C3D4, c(1000), c(2000));
    assert_eq!(
        down.payload(),
        &[0xD4, 0xC3, 0xB2, 0xA1, 0xE8, 0x03, 0xD0, 0x07]
    );

    // Up: session 0xA1B2C3D4.
    assert_eq!(
        Packet::up(5, 0xA1B2C3D4).payload(),
        &[0xD4, 0xC3, 0xB2, 0xA1]
    );

    // Abort / Release are empty.
    assert_eq!(Packet::abort(6).payload(), &[]);
    assert_eq!(Packet::release(7).payload(), &[]);

    // SetBackend: BleHogp = 2.
    assert_eq!(Packet::set_backend(8, Backend::BleHogp).payload(), &[2]);

    // Ping: nonce 0xDEADBEEF.
    assert_eq!(
        Packet::ping(9, 0xDEADBEEF).payload(),
        &[0xEF, 0xBE, 0xAD, 0xDE]
    );

    // Ack: status Busy=4, active_seq 0x12345678.
    assert_eq!(
        Packet::ack(10, Status::Busy, 0x12345678).payload(),
        &[0x04, 0x78, 0x56, 0x34, 0x12]
    );

    // Event: Failed=3, detail=7.
    assert_eq!(
        Packet::event(11, TerminalStatus::Failed, 7).payload(),
        &[0x03, 0x07]
    );

    // Status: InProgress=6, active_seq 0xCAFEBABE, UsbOtg=1, active_session 0x0BADF00D.
    let status = Packet::status(
        12,
        StatusReport {
            status: Status::InProgress,
            active_seq: 0xCAFEBABE,
            backend: Backend::UsbOtg,
            active_session: 0x0BADF00D,
        },
    );
    assert_eq!(
        status.payload(),
        &[0x06, 0xBE, 0xBA, 0xFE, 0xCA, 0x01, 0x0D, 0xF0, 0xAD, 0x0B]
    );

    // Move: session 0xA1B2C3D4, x=1234 (0x04D2), y=5678 (0x162E).
    assert_eq!(
        Packet::move_to(13, 0xA1B2C3D4, c(1234), c(5678)).payload(),
        &[0xD4, 0xC3, 0xB2, 0xA1, 0xD2, 0x04, 0x2E, 0x16]
    );

    // Every payload decodes back through the typed message layer.
    for packet in sample_packets() {
        let message = packet.message().unwrap();
        assert_eq!(
            Message::decode_payload(packet.kind(), packet.payload()).unwrap(),
            message
        );
        assert_eq!(message.kind(), packet.kind());
    }
}

#[test]
fn all_packet_kinds_roundtrip_frame_and_wire() {
    let packets = sample_packets();
    assert_eq!(packets.len(), Kind::ALL.len());

    for (packet, expected_kind) in packets.iter().zip(Kind::ALL) {
        assert_eq!(packet.kind(), expected_kind);
        assert_eq!(packet.version(), VERSION);
        assert_eq!(packet.flags(), flags::default_for(expected_kind));
        assert!(packet.payload_len() <= MAX_PAYLOAD);

        // Unescaped frame and header field checks.
        let frame = encoded_frame(packet);
        assert_eq!(frame.len(), HEADER_LEN + packet.payload_len() + 2);
        assert_eq!(frame[0], VERSION);
        assert_eq!(frame[1], u8::from(expected_kind));
        assert_eq!(frame[2], packet.flags());
        assert_eq!(&frame[3..7], &packet.seq().to_le_bytes());
        assert_eq!(
            &frame[7..9],
            &(packet.payload_len() as u16).to_le_bytes()
        );
        assert_eq!(&frame[9..9 + packet.payload_len()], packet.payload());
        let stored_crc = u16::from_le_bytes([frame[frame.len() - 2], frame[frame.len() - 1]]);
        assert_eq!(stored_crc, crc16_ccitt_false(&frame[..frame.len() - 2]));
        assert_eq!(Packet::decode_frame(&frame).unwrap(), *packet);

        // Wire roundtrip: COBS bytes contain no zero; only final delimiter is zero.
        let wire = packet.to_wire().unwrap();
        assert_eq!(wire.last(), Some(&DELIMITER));
        assert!(!wire[..wire.len() - 1].contains(&DELIMITER));
        assert!(wire.len() <= MAX_WIRE_FRAME_LEN);
        assert_eq!(Packet::decode_wire(&wire).unwrap(), *packet);
        assert_eq!(
            Packet::from_wire(&wire[..wire.len() - 1]).unwrap(),
            *packet
        );

        // encode_wire appends exactly the same bytes.
        let mut appended = Vec::new();
        packet.encode_wire(&mut appended).unwrap();
        assert_eq!(appended, wire);

        // Typed message roundtrip.
        let message = packet.message().unwrap();
        assert_eq!(Packet::from_message(packet.seq(), message), *packet);

        // Single-frame stream parse.
        let mut parser = StreamParser::new();
        let events = parse_bytes(&mut parser, &wire);
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].as_ref().unwrap(), packet);
        assert_eq!(parser.pending_len(), 0);
    }

    // Event convenience constructors.
    assert_eq!(Packet::done(9), Packet::event(9, TerminalStatus::Done, 0));
    assert_eq!(
        Packet::aborted(9),
        Packet::event(9, TerminalStatus::Aborted, 0)
    );
    assert_eq!(
        Packet::failed(9, 4),
        Packet::event(9, TerminalStatus::Failed, 4)
    );
}

#[test]
fn kind_classification_and_default_flags() {
    assert_eq!(Kind::DRAG, Kind::Swipe);
    let expected_opcodes = [1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13];
    for (kind, opcode) in Kind::ALL.into_iter().zip(expected_opcodes) {
        assert_eq!(u8::from(kind), opcode);
        assert_eq!(Kind::try_from(opcode).unwrap(), kind);
        assert_eq!(kind.is_streaming(), kind == Kind::Move);
        assert_eq!(kind.is_reliable(), kind != Kind::Move);
    }
    assert_eq!(Kind::try_from(0), Err(ProtocolError::UnknownKind(0)));
    assert_eq!(Kind::try_from(14), Err(ProtocolError::UnknownKind(14)));

    assert!(Kind::Move.is_streaming());
    assert!(!Kind::Move.is_reliable());
    assert!(Kind::Tap.is_reliable());
    assert!(!Kind::Tap.is_streaming());
    assert!(Kind::Abort.is_always_accepted());
    assert!(Kind::Release.is_always_accepted());
    assert!(!Kind::Tap.is_always_accepted());
    for kind in [Kind::Ack, Kind::Event, Kind::Status] {
        assert!(kind.is_response());
    }
    assert!(!Kind::Tap.is_response());

    assert_eq!(flags::default_for(Kind::Tap), flags::RELIABLE);
    assert_eq!(flags::default_for(Kind::Abort), flags::RELIABLE);
    assert_eq!(flags::default_for(Kind::Move), flags::STREAM);
    assert_eq!(flags::default_for(Kind::Ack), flags::RESPONSE);
    assert_eq!(flags::default_for(Kind::Status), flags::RESPONSE);
    assert_eq!(
        flags::default_for(Kind::Event),
        flags::RESPONSE | flags::TERMINAL
    );
    assert!(flags::is_reliable(flags::RELIABLE));
    assert!(!flags::is_reliable(flags::STREAM));
    assert!(flags::is_stream(flags::STREAM));
    assert!(flags::is_response(flags::RESPONSE));
    assert!(flags::is_terminal(flags::RESPONSE | flags::TERMINAL));

    // Status/terminal code mapping shares the terminal discriminants.
    assert_eq!(Status::from(TerminalStatus::Done), Status::Done);
    assert_eq!(Status::from(TerminalStatus::Aborted), Status::Aborted);
    assert_eq!(Status::from(TerminalStatus::Failed), Status::Failed);
    assert_eq!(TerminalStatus::try_from(Status::Done), Ok(TerminalStatus::Done));
    assert_eq!(
        TerminalStatus::try_from(Status::Failed),
        Ok(TerminalStatus::Failed)
    );
    assert_eq!(
        TerminalStatus::try_from(Status::Idle),
        Err(ProtocolError::InvalidTerminalStatus(Status::Idle as u8))
    );
    assert!(Status::Done.is_terminal());
    assert!(Status::Aborted.is_terminal());
    assert!(Status::Failed.is_terminal());
    assert!(!Status::AcceptedStarted.is_terminal());
    assert!(!Status::InProgress.is_terminal());
}

#[test]
fn coordinate_and_enum_validation() {
    assert_eq!(Coord::new(0), Ok(Coord::MIN));
    assert_eq!(Coord::new(32767), Ok(Coord::MAX));
    assert_eq!(Coord::new(32768), Err(ProtocolError::InvalidCoord(32768)));
    assert_eq!(
        Coord::try_from(40000u16),
        Err(ProtocolError::InvalidCoord(40000))
    );
    assert_eq!(u16::from(Coord::MAX), 32767);

    // Out-of-range coordinate inside an otherwise valid raw frame payload.
    let mut tap_payload = vec![0u8; 8];
    tap_payload[0..2].copy_from_slice(&32768u16.to_le_bytes());
    tap_payload[2..4].copy_from_slice(&0u16.to_le_bytes());
    let bad_tap = Packet::new(Kind::Tap, 1, tap_payload).unwrap();
    assert_eq!(bad_tap.message(), Err(ProtocolError::InvalidCoord(32768)));

    // Invalid enum discriminants in typed payloads.
    let mut swipe_payload = vec![0u8; 15];
    swipe_payload[14] = 9;
    assert_eq!(
        Message::decode_payload(Kind::Swipe, &swipe_payload),
        Err(ProtocolError::InvalidEasing(9))
    );
    assert_eq!(
        Message::decode_payload(Kind::SetBackend, &[9]),
        Err(ProtocolError::InvalidBackend(9))
    );
    assert_eq!(
        Message::decode_payload(Kind::Ack, &[0x7F, 0, 0, 0, 0]),
        Err(ProtocolError::InvalidStatus(0x7F))
    );
    assert_eq!(
        Message::decode_payload(Kind::Event, &[0, 0]),
        Err(ProtocolError::InvalidTerminalStatus(0))
    );
    assert_eq!(
        Message::decode_payload(Kind::Event, &[4, 0]),
        Err(ProtocolError::InvalidTerminalStatus(4))
    );
    let mut status_payload = vec![Status::Idle as u8, 0, 0, 0, 0, 9, 0, 0, 0, 0];
    status_payload[5] = 9;
    assert_eq!(
        Message::decode_payload(Kind::Status, &status_payload),
        Err(ProtocolError::InvalidBackend(9))
    );

    // Wrong payload lengths for typed messages.
    assert_eq!(
        Message::decode_payload(Kind::Tap, &[0; 7]),
        Err(ProtocolError::InvalidPayloadLength {
            kind: Kind::Tap,
            expected: 8,
            actual: 7
        })
    );
    assert_eq!(
        Message::decode_payload(Kind::Abort, &[0]),
        Err(ProtocolError::InvalidPayloadLength {
            kind: Kind::Abort,
            expected: 0,
            actual: 1
        })
    );
    assert_eq!(
        Message::decode_payload(Kind::Release, &[1]),
        Err(ProtocolError::InvalidPayloadLength {
            kind: Kind::Release,
            expected: 0,
            actual: 1
        })
    );
    assert_eq!(
        Packet::new(Kind::Tap, 1, vec![0; 7]).unwrap().message(),
        Err(ProtocolError::InvalidPayloadLength {
            kind: Kind::Tap,
            expected: 8,
            actual: 7
        })
    );
}

#[test]
fn packet_rejects_invalid_payloads_and_buffers() {
    let too_long = vec![0xAA; MAX_PAYLOAD + 1];
    assert_eq!(
        Packet::new(Kind::Tap, 1, too_long.clone()),
        Err(ProtocolError::PayloadTooLong {
            len: MAX_PAYLOAD + 1
        })
    );
    assert_eq!(
        Packet::with_flags(Kind::Tap, 0, 1, too_long),
        Err(ProtocolError::PayloadTooLong {
            len: MAX_PAYLOAD + 1
        })
    );

    let max_raw = Packet::new(Kind::Tap, 1, vec![0x55; MAX_PAYLOAD]).unwrap();
    assert_eq!(max_raw.payload_len(), MAX_PAYLOAD);
    assert_eq!(max_raw.payload().len(), MAX_PAYLOAD);

    let tap = Packet::tap(42, c(1), c(2), 3);
    let mut tiny = [0u8; 10];
    assert_eq!(
        tap.encode_frame(&mut tiny),
        Err(ProtocolError::BufferTooSmall {
            needed: HEADER_LEN + 8 + 2,
            have: 10
        })
    );

    assert_eq!(
        Packet::decode_frame(&[0u8; 10]),
        Err(ProtocolError::FrameTooShort { len: 10 })
    );
    assert_eq!(
        Packet::decode_frame(&[0u8; MAX_FRAME_LEN + 1]),
        Err(ProtocolError::FrameTooLong {
            len: MAX_FRAME_LEN + 1
        })
    );
    assert_eq!(Packet::decode_wire(&[]), Err(ProtocolError::EmptyFrame));
    assert_eq!(Packet::decode_wire(&[0]), Err(ProtocolError::EmptyFrame));

    // Custom flags are preserved across frame roundtrip.
    let custom = Packet::with_flags(Kind::Ping, 0xAA, 0x11223344, vec![1, 2, 3, 4]).unwrap();
    let custom_frame = encoded_frame(&custom);
    assert_eq!(custom_frame[2], 0xAA);
    assert_eq!(Packet::decode_frame(&custom_frame).unwrap(), custom);

    let frame = encoded_frame(&tap);
    assert_eq!(Packet::decode_frame(&frame).unwrap(), tap);

    // Extra byte / truncated frame / header payload_len mismatch.
    let mut extra = frame.clone();
    extra.push(0);
    assert_eq!(
        Packet::decode_frame(&extra),
        Err(ProtocolError::PayloadLengthMismatch {
            declared: 8,
            actual: frame.len() + 1
        })
    );
    let truncated = frame[..frame.len() - 1].to_vec();
    assert_eq!(
        Packet::decode_frame(&truncated),
        Err(ProtocolError::PayloadLengthMismatch {
            declared: 8,
            actual: frame.len() - 1
        })
    );
    let mut bad_decl = frame.clone();
    bad_decl[7..9].copy_from_slice(&9u16.to_le_bytes());
    assert_eq!(
        Packet::decode_frame(&bad_decl),
        Err(ProtocolError::PayloadLengthMismatch {
            declared: 9,
            actual: frame.len()
        })
    );

    // Bad version and unknown kind are rejected before CRC.
    let mut bad_version = frame.clone();
    bad_version[0] = 2;
    assert_eq!(
        Packet::decode_frame(&bad_version),
        Err(ProtocolError::BadVersion { got: 2 })
    );
    let mut bad_kind = frame.clone();
    bad_kind[1] = 0x7F;
    assert_eq!(
        Packet::decode_frame(&bad_kind),
        Err(ProtocolError::UnknownKind(0x7F))
    );

    // CRC covers header and payload; corruption in either is detected.
    let stored_crc = u16::from_le_bytes([frame[frame.len() - 2], frame[frame.len() - 1]]);
    let mut bad_payload = frame.clone();
    bad_payload[9] ^= 0xFF;
    match Packet::decode_frame(&bad_payload) {
        Err(ProtocolError::CrcMismatch { expected, actual }) => {
            assert_eq!(expected, stored_crc);
            assert_ne!(actual, expected);
        }
        other => panic!("expected CRC mismatch, got {other:?}"),
    }
    let mut bad_header = frame.clone();
    bad_header[3] ^= 0x01; // seq byte
    match Packet::decode_frame(&bad_header) {
        Err(ProtocolError::CrcMismatch { expected, actual }) => {
            assert_eq!(expected, stored_crc);
            assert_ne!(actual, expected);
        }
        other => panic!("expected CRC mismatch, got {other:?}"),
    }
    let mut bad_crc_field = frame.clone();
    let last = bad_crc_field.len() - 1;
    bad_crc_field[last] ^= 0xFF;
    match Packet::decode_frame(&bad_crc_field) {
        Err(ProtocolError::CrcMismatch { expected, actual }) => {
            assert_eq!(actual, stored_crc);
            assert_ne!(expected, actual);
        }
        other => panic!("expected CRC mismatch, got {other:?}"),
    }
}

#[test]
fn cobs_payload_zero_bytes_and_delimiter_boundaries() {
    let direct_src = [0x00, 0x01, 0x02, 0x00, 0x00, 0xFF, 0x00];
    let encoded = cobs::encode(&direct_src);
    assert!(!encoded.contains(&0));
    assert_eq!(cobs::decode(&encoded).unwrap(), direct_src);
    assert_eq!(cobs::encode(&[]), vec![0x01]);
    assert_eq!(cobs::decode(&[0x01]).unwrap(), Vec::<u8>::new());
    assert_eq!(cobs::encode(&[0x00]), vec![0x01, 0x01]);
    assert_eq!(cobs::decode(&[0x01, 0x01]).unwrap(), vec![0x00]);
    assert_eq!(cobs::decode(&[]), Err(CobsError::EmptyInput));
    assert_eq!(cobs::decode(&[0x00]), Err(CobsError::ZeroByte));

    let worst_source = vec![0xAB; MAX_FRAME_LEN];
    let worst_encoded = cobs::encode(&worst_source);
    assert_eq!(worst_encoded.len(), MAX_ENCODED_FRAME_LEN);
    assert_eq!(cobs::decode(&worst_encoded).unwrap(), worst_source);

    let pattern_256: Vec<u8> = (0..MAX_PAYLOAD)
        .map(|i| {
            if i % 3 == 0 {
                0x00
            } else if i % 7 == 0 {
                0xFF
            } else {
                i as u8
            }
        })
        .collect();

    for payload in [
        vec![0u8; 4],
        vec![0, 1, 0, 255, 0, 0],
        vec![0xFF; 16],
        pattern_256,
    ] {
        let packet = Packet::new(Kind::Ping, 0x12345678, payload.clone()).unwrap();
        assert_eq!(packet.payload(), payload.as_slice());
        let wire = packet.to_wire().unwrap();
        assert_eq!(wire.last(), Some(&DELIMITER));
        assert!(!wire[..wire.len() - 1].contains(&DELIMITER));
        assert_eq!(Packet::decode_wire(&wire).unwrap(), packet);
        assert_eq!(
            Packet::decode_wire(&wire[..wire.len() - 1]).unwrap(),
            packet
        );

        // Feed the frame one byte at a time; delimiter arrives on its own chunk.
        let mut parser = StreamParser::new();
        let mut events = Vec::new();
        for byte in &wire {
            events.extend(parser.push(std::slice::from_ref(byte)));
        }
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].as_ref().unwrap(), &packet);
        assert_eq!(parser.pending_len(), 0);
    }
}

#[test]
fn max_payload_frame_accepted_and_oversized_rejected() {
    let payload: Vec<u8> = (0..MAX_PAYLOAD)
        .map(|i| if i < 2 || i % 11 == 0 { 0 } else { (i * 37) as u8 })
        .collect();
    let packet = Packet::new(Kind::Tap, 0xDEADBEEF, payload).unwrap();
    let frame = encoded_frame(&packet);
    assert_eq!(frame.len(), MAX_FRAME_LEN);
    assert_eq!(Packet::decode_frame(&frame).unwrap(), packet);

    let wire = packet.to_wire().unwrap();
    assert!(wire.len() <= MAX_WIRE_FRAME_LEN);
    assert_eq!(Packet::decode_wire(&wire).unwrap(), packet);

    let mut parser = StreamParser::new();
    let events = parser.push(&wire);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].as_ref().unwrap(), &packet);

    let mut oversized_frame = frame.clone();
    oversized_frame.push(0);
    assert_eq!(
        Packet::decode_frame(&oversized_frame),
        Err(ProtocolError::FrameTooLong {
            len: MAX_FRAME_LEN + 1
        })
    );

    assert_eq!(
        Packet::new(Kind::Tap, 1, vec![0; MAX_PAYLOAD + 1]),
        Err(ProtocolError::PayloadTooLong {
            len: MAX_PAYLOAD + 1
        })
    );
}

#[test]
fn stream_parser_handles_all_chunk_sizes_and_empty_chunks() {
    let packets = sample_packets();
    let mut stream = Vec::new();
    for packet in &packets {
        stream.extend_from_slice(&packet.to_wire().unwrap());
    }

    for chunk_size in [1usize, 2, 3, 5, 7, 13, 32, 64, stream.len()] {
        let mut parser = StreamParser::new();
        let mut events = Vec::new();
        for chunk in stream.chunks(chunk_size) {
            events.extend(parser.push(chunk));
        }
        assert_eq!(
            events.len(),
            packets.len(),
            "chunk_size={chunk_size} event count"
        );
        for (index, event) in events.iter().enumerate() {
            assert_eq!(
                event.as_ref().unwrap(),
                &packets[index],
                "chunk_size={chunk_size} packet {index}"
            );
        }
        assert_eq!(parser.pending_len(), 0);
    }

    // Irregular chunking including empty chunks.
    let pattern = [0usize, 1, 0, 2, 5, 0, 1, 17, 3, 0, 11, 2, 1];
    let mut parser = StreamParser::new();
    let mut events = Vec::new();
    let mut offset = 0usize;
    let mut pattern_index = 0usize;
    while offset < stream.len() {
        let take = pattern[pattern_index % pattern.len()].min(stream.len() - offset);
        let chunk = &stream[offset..offset + take];
        let got = parser.push(chunk);
        if take == 0 {
            assert!(got.is_empty(), "empty chunk must not emit events");
        }
        events.extend(got);
        offset += take;
        pattern_index += 1;
    }
    assert_eq!(events.len(), packets.len());
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.as_ref().unwrap(), &packets[index]);
    }
}

#[test]
fn stream_parser_multiple_frames_and_redundant_delimiters() {
    let packets = sample_packets();
    let mut chunk = vec![0u8, 0, 0];
    for packet in &packets {
        chunk.extend_from_slice(&packet.to_wire().unwrap());
        chunk.push(DELIMITER);
        chunk.push(DELIMITER);
    }

    let mut parser = StreamParser::new();
    let events = parser.push(&chunk);
    assert_eq!(events.len(), packets.len());
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.as_ref().unwrap(), &packets[index]);
    }
    assert_eq!(parser.pending_len(), 0);

    // Pure delimiter chunks are ignored.
    assert!(parser.push(&[0, 0, 0]).is_empty());
    assert_eq!(parser.pending_len(), 0);
}

#[test]
fn stream_parser_resyncs_after_corruption_garbage_and_invalid_kinds() {
    let first = Packet::tap(1, c(10), c(20), 40);
    let second = Packet::hold(2, c(30), c(40), 50);

    // Corrupt payload byte of frame 1, then valid frame 2: CRC error then resync.
    let mut frame = [0u8; MAX_FRAME_LEN];
    let frame_len = first.encode_frame(&mut frame).unwrap();
    frame[9] ^= 0xFF;
    let mut wire = cobs::encode(&frame[..frame_len]);
    wire.push(DELIMITER);
    wire.extend_from_slice(&second.to_wire().unwrap());
    let mut parser = StreamParser::new();
    let events = parser.push(&wire);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        &events[0],
        Err(ProtocolError::CrcMismatch { .. })
    ));
    assert_eq!(events[1].as_ref().unwrap(), &second);
    assert_eq!(parser.pending_len(), 0);

    // Garbage COBS segment (code byte overruns) then valid frame.
    let mut wire = vec![0xAA, 0xBB, 0xCC, 0xDD, 0xEE];
    wire.push(DELIMITER);
    wire.extend_from_slice(&second.to_wire().unwrap());
    let events = parser.push(&wire);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], Err(ProtocolError::Cobs(CobsError::InvalidCode)));
    assert_eq!(events[1].as_ref().unwrap(), &second);

    // Validly encoded frame with an unknown kind byte then valid frame.
    let mut frame = [0u8; MAX_FRAME_LEN];
    let frame_len = first.encode_frame(&mut frame).unwrap();
    frame[1] = 0x7F;
    let mut wire = cobs::encode(&frame[..frame_len]);
    wire.push(DELIMITER);
    wire.extend_from_slice(&second.to_wire().unwrap());
    let events = parser.push(&wire);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], Err(ProtocolError::UnknownKind(0x7F)));
    assert_eq!(events[1].as_ref().unwrap(), &second);
}

#[test]
fn stream_parser_oversize_rejection_and_resync() {
    let valid = Packet::ping(7, 0x12345678);
    let valid_wire = valid.to_wire().unwrap();

    // Oversize encoded segment: 270 non-zero bytes, well past the 269 limit.
    let mut wire = vec![0xAAu8; MAX_ENCODED_FRAME_LEN + 1];
    wire.push(DELIMITER);
    wire.extend_from_slice(&valid_wire);

    let mut parser = StreamParser::new();
    let events = parser.push(&wire);
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        Err(ProtocolError::FrameTooLong {
            len: MAX_ENCODED_FRAME_LEN + 1
        })
    );
    assert_eq!(events[1].as_ref().unwrap(), &valid);
    assert_eq!(parser.pending_len(), 0);

    // Chunked oversize frame still counts bytes until the delimiter.
    let mut parser = StreamParser::new();
    assert!(parser.push(&wire[..100]).is_empty());
    let events = parser.push(&wire[100..]);
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        Err(ProtocolError::FrameTooLong {
            len: MAX_ENCODED_FRAME_LEN + 1
        })
    );
    assert_eq!(events[1].as_ref().unwrap(), &valid);

    // Exact encoded limit is accepted as a buffer (it is decoded/validated,
    // not rejected by the length guard itself), while pending length saturates
    // with overflow tracking.
    let mut parser = StreamParser::new();
    assert!(parser.push(&vec![0xAAu8; MAX_ENCODED_FRAME_LEN]).is_empty());
    assert_eq!(parser.pending_len(), MAX_ENCODED_FRAME_LEN);
    assert!(parser.push(&[0xAA]).is_empty());
    assert_eq!(parser.pending_len(), MAX_ENCODED_FRAME_LEN + 1);
    let events = parser.push(&[DELIMITER]);
    assert_eq!(
        events,
        vec![Err(ProtocolError::FrameTooLong {
            len: MAX_ENCODED_FRAME_LEN + 1
        })]
    );
    assert_eq!(parser.pending_len(), 0);

    // A COBS segment that decodes to an unescaped frame longer than 267 bytes
    // (269 x 0x01 decodes to 268 zero bytes) is rejected as a frame too long.
    let mut wire = vec![0x01u8; MAX_ENCODED_FRAME_LEN];
    wire.push(DELIMITER);
    wire.extend_from_slice(&valid_wire);
    let mut parser = StreamParser::new();
    let events = parser.push(&wire);
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        Err(ProtocolError::FrameTooLong {
            len: MAX_FRAME_LEN + 1
        })
    );
    assert_eq!(events[1].as_ref().unwrap(), &valid);
}

#[test]
fn stream_parser_pending_partial_and_reset() {
    let first = Packet::tap(1, c(5), c(6), 7);
    let second = Packet::up(2, 99);
    let wire1 = first.to_wire().unwrap();
    let wire2 = second.to_wire().unwrap();

    let mut parser = StreamParser::new();
    let partial = &wire1[..wire1.len() - 1];
    assert!(parser.push(partial).is_empty());
    assert_eq!(parser.pending_len(), partial.len());

    // Delimiter arrives in a later chunk and completes the first frame.
    let events = parser.push(&[DELIMITER]);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].as_ref().unwrap(), &first);
    assert_eq!(parser.pending_len(), 0);

    // A partial second frame is discarded by reset (link reconnect).
    assert!(parser.push(&wire2[..3]).is_empty());
    assert_eq!(parser.pending_len(), 3);
    parser.reset();
    assert_eq!(parser.pending_len(), 0);

    let events = parser.push(&wire2);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].as_ref().unwrap(), &second);
}

#[test]
fn dedupe_retry_replays_state_without_reexecution() {
    let mut dedupe = Dedupe::new(4);
    assert_eq!(dedupe.capacity(), 4);
    assert!(dedupe.is_empty());
    assert_eq!(dedupe.len(), 0);
    assert_eq!(dedupe.check(10), None);
    assert_eq!(dedupe.status(10), None);
    assert!(!dedupe.contains(10));

    assert_eq!(dedupe.accept(10), Accept::New);
    assert_eq!(dedupe.check(10), Some(Status::AcceptedStarted));
    assert_eq!(dedupe.len(), 1);

    // Retry after immediate ACK: duplicate, no mutation, no re-execution.
    assert_eq!(
        dedupe.accept(10),
        Accept::Duplicate(Status::AcceptedStarted)
    );
    assert_eq!(dedupe.len(), 1);

    // In-progress state is replayed on retry.
    assert!(dedupe.update(10, Status::InProgress));
    assert_eq!(dedupe.status(10), Some(Status::InProgress));
    assert_eq!(dedupe.accept(10), Accept::Duplicate(Status::InProgress));

    // Terminal states are replayed; each maps to its Status code.
    assert!(dedupe.finish(10, TerminalStatus::Done));
    assert_eq!(dedupe.check(10), Some(Status::Done));
    assert_eq!(dedupe.accept(10), Accept::Duplicate(Status::Done));

    assert_eq!(dedupe.accept(11), Accept::New);
    assert!(dedupe.finish(11, TerminalStatus::Aborted));
    assert_eq!(dedupe.check(11), Some(Status::Aborted));
    assert_eq!(dedupe.accept(11), Accept::Duplicate(Status::Aborted));

    assert_eq!(dedupe.accept(12), Accept::New);
    assert!(dedupe.finish(12, TerminalStatus::Failed));
    assert_eq!(dedupe.check(12), Some(Status::Failed));
    assert_eq!(dedupe.accept(12), Accept::Duplicate(Status::Failed));

    // Unknown sequences are never inserted by update/finish.
    assert!(!dedupe.update(99, Status::Done));
    assert!(!dedupe.finish(99, TerminalStatus::Done));
    assert_eq!(dedupe.check(99), None);
    assert_eq!(dedupe.len(), 3);

    // Direct updates can record rejection/busy/etc. state.
    assert_eq!(dedupe.accept(13), Accept::New);
    assert!(dedupe.update(13, Status::Rejected));
    assert_eq!(dedupe.accept(13), Accept::Duplicate(Status::Rejected));
    assert_eq!(dedupe.len(), 4);

    dedupe.clear();
    assert!(dedupe.is_empty());
    assert_eq!(dedupe.check(10), None);
    assert_eq!(dedupe.accept(10), Accept::New);
}

#[test]
fn dedupe_window_is_bounded_and_evicts_oldest() {
    let mut dedupe = Dedupe::new(3);
    for seq in 1..=3 {
        assert_eq!(dedupe.accept(seq), Accept::New);
        assert!(dedupe.len() <= dedupe.capacity());
    }
    assert_eq!(dedupe.len(), 3);
    assert_eq!(dedupe.check(1), Some(Status::AcceptedStarted));

    // Accepting a new sequence evicts the oldest entry (FIFO), not a recently
    // referenced one.
    assert_eq!(dedupe.accept(4), Accept::New);
    assert_eq!(dedupe.len(), 3);
    assert_eq!(dedupe.check(1), None);
    assert_eq!(dedupe.check(2), Some(Status::AcceptedStarted));
    assert_eq!(dedupe.check(4), Some(Status::AcceptedStarted));

    // Evicted sequence behaves as new again; boundedness holds indefinitely.
    assert_eq!(dedupe.accept(1), Accept::New);
    assert_eq!(dedupe.check(2), None);
    for seq in 100..200 {
        assert_eq!(dedupe.accept(seq), Accept::New);
        assert!(dedupe.len() <= dedupe.capacity());
    }
    assert_eq!(dedupe.len(), 3);
    assert_eq!(dedupe.check(199), Some(Status::AcceptedStarted));
    assert_eq!(dedupe.check(100), None);

    // Capacity 1 keeps only the latest sequence.
    let mut single = Dedupe::new(1);
    assert_eq!(single.accept(7), Accept::New);
    assert_eq!(single.accept(7), Accept::Duplicate(Status::AcceptedStarted));
    assert_eq!(single.accept(8), Accept::New);
    assert_eq!(single.check(7), None);
    assert_eq!(single.check(8), Some(Status::AcceptedStarted));
    assert_eq!(single.len(), 1);

    // Default capacity is bounded and non-zero.
    let default = Dedupe::default();
    assert_eq!(default.capacity(), Dedupe::DEFAULT_CAPACITY);
    assert_eq!(default.len(), 0);
}

#[test]
fn dedupe_windows_are_independent_per_peer_session() {
    // One Dedupe instance per control peer/session: identical sequence numbers
    // on different peers or sessions must not suppress each other.
    let mut usb = Dedupe::new(4);
    let mut ble = Dedupe::new(4);

    assert_eq!(usb.accept(7), Accept::New);
    assert_eq!(ble.accept(7), Accept::New);
    assert_eq!(usb.accept(7), Accept::Duplicate(Status::AcceptedStarted));
    assert_eq!(ble.accept(7), Accept::Duplicate(Status::AcceptedStarted));

    assert!(usb.finish(7, TerminalStatus::Done));
    assert_eq!(usb.accept(7), Accept::Duplicate(Status::Done));
    assert_eq!(ble.check(7), Some(Status::AcceptedStarted));
    assert_eq!(ble.accept(7), Accept::Duplicate(Status::AcceptedStarted));

    // Starting a new session clears only that window.
    ble.clear();
    assert_eq!(ble.accept(7), Accept::New);
    assert_eq!(usb.check(7), Some(Status::Done));
}
