//! BLE GATT control-service transport and input engine.
//!
//! The Mac (or another control central) writes framed protocol bytes to the control RX
//! characteristic, and the firmware parses them with `protocol::StreamParser`, executes a
//! single-owner input state machine driving the HOGP touch report path, and sends framed
//! responses/events on the control TX notification characteristic. The NimBLE host task
//! only enqueues write chunks/disconnect notifications; all engine and notification work
//! runs on the main loop.

use core::cmp::min;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};

use esp_idf_svc::sys::esp_timer_get_time;
use log::{info, warn};
use protocol::{
    Accept, Backend, Dedupe, Easing, Message, Packet, Status, StreamParser, TerminalStatus,
};

use crate::ble::{self, ControlNotifyError, TouchAction, TouchError};
use crate::gatt::CONTROL_WRITE_MAX;

const RX_QUEUE_CAP: usize = 8;
const DISCONNECT_QUEUE_CAP: usize = 8;
const MAX_OUTBOUND_BYTES: usize = 8192;
const MAX_CHUNKS_PER_TICK: usize = 8;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn now_us() -> i64 {
    unsafe { esp_timer_get_time() }
}

// ---------------------------------------------------------------------------
// NimBLE-host-task -> main-loop bridges (bounded, allocation-free producers)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct RxChunk {
    conn_handle: u16,
    len: u16,
    data: [u8; CONTROL_WRITE_MAX],
}

impl RxChunk {
    const EMPTY: Self = Self {
        conn_handle: 0,
        len: 0,
        data: [0; CONTROL_WRITE_MAX],
    };
}

struct RxQueue {
    chunks: [RxChunk; RX_QUEUE_CAP],
    head: usize,
    count: usize,
}

impl RxQueue {
    const fn new() -> Self {
        Self {
            chunks: [RxChunk::EMPTY; RX_QUEUE_CAP],
            head: 0,
            count: 0,
        }
    }

    fn push(&mut self, conn_handle: u16, data: &[u8]) -> bool {
        if data.len() > CONTROL_WRITE_MAX || self.count == RX_QUEUE_CAP {
            return false;
        }
        let index = (self.head + self.count) % RX_QUEUE_CAP;
        let chunk = &mut self.chunks[index];
        chunk.conn_handle = conn_handle;
        chunk.len = data.len() as u16;
        chunk.data[..data.len()].copy_from_slice(data);
        self.count += 1;
        true
    }

    fn pop(&mut self) -> Option<RxChunk> {
        if self.count == 0 {
            return None;
        }
        let chunk = self.chunks[self.head];
        self.head = (self.head + 1) % RX_QUEUE_CAP;
        self.count -= 1;
        Some(chunk)
    }

    fn clear(&mut self) {
        self.head = 0;
        self.count = 0;
    }
}

static RX_QUEUE: Mutex<RxQueue> = Mutex::new(RxQueue::new());

/// Queue one raw write chunk from the control RX characteristic. Called from the NimBLE
/// GATT access callback; must not block or call back into NimBLE.
pub fn enqueue_rx(conn_handle: u16, data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }
    lock(&RX_QUEUE).push(conn_handle, data)
}

struct ConnQueue {
    conns: [u16; DISCONNECT_QUEUE_CAP],
    head: usize,
    count: usize,
}

impl ConnQueue {
    const fn new() -> Self {
        Self {
            conns: [0; DISCONNECT_QUEUE_CAP],
            head: 0,
            count: 0,
        }
    }

    fn push(&mut self, conn_handle: u16) -> bool {
        if self.count == DISCONNECT_QUEUE_CAP {
            return false;
        }
        let index = (self.head + self.count) % DISCONNECT_QUEUE_CAP;
        self.conns[index] = conn_handle;
        self.count += 1;
        true
    }

    fn pop(&mut self) -> Option<u16> {
        if self.count == 0 {
            return None;
        }
        let conn_handle = self.conns[self.head];
        self.head = (self.head + 1) % DISCONNECT_QUEUE_CAP;
        self.count -= 1;
        Some(conn_handle)
    }

    fn clear(&mut self) {
        self.head = 0;
        self.count = 0;
    }
}

static DISCONNECT_QUEUE: Mutex<ConnQueue> = Mutex::new(ConnQueue::new());
static RESET_PENDING: AtomicBool = AtomicBool::new(false);

/// Notify the control engine that a connection went away. Safe to call from NimBLE
/// callbacks: only enqueues the handle for the main loop.
pub fn on_disconnect(conn_handle: u16) {
    if !lock(&DISCONNECT_QUEUE).push(conn_handle) {
        warn!("control disconnect queue overflow; handle={conn_handle}");
    }
}

/// Notify the control engine that the NimBLE host reset. Safe to call from NimBLE callbacks.
pub fn on_host_reset() {
    RESET_PENDING.store(true, Ordering::SeqCst);
}

// ---------------------------------------------------------------------------
// Control peers and single-owner input engine
// ---------------------------------------------------------------------------

struct ControlPeer {
    conn_handle: u16,
    parser: StreamParser,
    dedupe: Dedupe,
    out: Vec<u8>,
    out_offset: usize,
}

impl ControlPeer {
    fn new(conn_handle: u16) -> Self {
        Self {
            conn_handle,
            parser: StreamParser::new(),
            dedupe: Dedupe::default(),
            out: Vec::new(),
            out_offset: 0,
        }
    }

    fn enqueue_wire(&mut self, wire: &[u8]) {
        let pending = self.out.len().saturating_sub(self.out_offset);
        if pending + wire.len() > MAX_OUTBOUND_BYTES {
            warn!(
                "control outbound queue overflow conn={}; dropping {} queued bytes",
                self.conn_handle, pending
            );
            self.out.clear();
            self.out_offset = 0;
        }
        if wire.len() <= MAX_OUTBOUND_BYTES {
            self.out.extend_from_slice(wire);
        }
    }

    fn compact_out(&mut self) {
        if self.out_offset >= self.out.len() {
            self.out.clear();
            self.out_offset = 0;
        } else if self.out_offset >= 4096 && self.out_offset * 2 >= self.out.len() {
            self.out.drain(..self.out_offset);
            self.out_offset = 0;
        }
    }
}

struct LowSession {
    owner: u16,
    session_id: u32,
    down_seq: u32,
}

#[derive(Clone, Copy)]
enum ActiveKind {
    Tap {
        up_at_us: i64,
    },
    Hold {
        up_at_us: i64,
    },
    Swipe {
        x1: u16,
        y1: u16,
        x2: u16,
        y2: u16,
        duration_us: i64,
        steps: u16,
        easing: Easing,
        started_us: i64,
        last_step: u16,
    },
}

struct ActiveCommand {
    seq: u32,
    owner: u16,
    kind: ActiveKind,
}

struct PendingMove {
    session_id: u32,
    x: u16,
    y: u16,
}

struct ControlState {
    peers: Vec<ControlPeer>,
    backend: Backend,
    active: Option<ActiveCommand>,
    low: Option<LowSession>,
    touch_down: bool,
    pending_move: Option<PendingMove>,
}

impl ControlState {
    const fn new() -> Self {
        Self {
            peers: Vec::new(),
            backend: Backend::Auto,
            active: None,
            low: None,
            touch_down: false,
            pending_move: None,
        }
    }

    fn peer_mut(&mut self, conn_handle: u16) -> &mut ControlPeer {
        if let Some(index) = self
            .peers
            .iter()
            .position(|peer| peer.conn_handle == conn_handle)
        {
            &mut self.peers[index]
        } else {
            self.peers.push(ControlPeer::new(conn_handle));
            self.peers.last_mut().expect("just pushed control peer")
        }
    }

    fn peer_mut_opt(&mut self, conn_handle: u16) -> Option<&mut ControlPeer> {
        self.peers
            .iter_mut()
            .find(|peer| peer.conn_handle == conn_handle)
    }

    fn blocking_seq(&self) -> u32 {
        self.active
            .as_ref()
            .map(|active| active.seq)
            .or_else(|| self.low.as_ref().map(|low| low.down_seq))
            .unwrap_or(0)
    }

    fn busy_owner(&self) -> Option<u32> {
        match self.blocking_seq() {
            0 => None,
            seq => Some(seq),
        }
    }

    fn dedupe_status(&self, conn_handle: u16, seq: u32) -> Option<Status> {
        self.peers
            .iter()
            .find(|peer| peer.conn_handle == conn_handle)
            .and_then(|peer| peer.dedupe.check(seq))
    }

    fn claim_seq(&mut self, conn_handle: u16, seq: u32) -> bool {
        matches!(self.peer_mut(conn_handle).dedupe.accept(seq), Accept::New)
    }

    fn finish_dedupe(&mut self, conn_handle: u16, seq: u32, status: TerminalStatus) {
        if let Some(peer) = self.peer_mut_opt(conn_handle) {
            peer.dedupe.finish(seq, status);
        }
    }

    fn enqueue_packet(&mut self, conn_handle: u16, packet: &Packet) {
        let Some(peer) = self.peer_mut_opt(conn_handle) else {
            return;
        };
        match packet.to_wire() {
            Ok(wire) => peer.enqueue_wire(&wire),
            Err(err) => warn!("control response encode failed: {err}"),
        }
    }

    fn enqueue_ack(&mut self, conn_handle: u16, seq: u32, status: Status, active_seq: u32) {
        self.enqueue_packet(conn_handle, &Packet::ack(seq, status, active_seq));
    }

    fn enqueue_event(
        &mut self,
        conn_handle: u16,
        seq: u32,
        status: TerminalStatus,
        detail: u8,
    ) {
        self.enqueue_packet(conn_handle, &Packet::event(seq, status, detail));
    }

    fn reset_after_host_reset(&mut self) {
        self.peers.clear();
        self.active = None;
        self.low = None;
        self.touch_down = false;
        self.pending_move = None;
        self.backend = Backend::Auto;
    }
}

static CONTROL_STATE: Mutex<ControlState> = Mutex::new(ControlState::new());

fn state() -> MutexGuard<'static, ControlState> {
    lock(&CONTROL_STATE)
}

fn replay_if_duplicate(st: &mut ControlState, conn_handle: u16, seq: u32) -> bool {
    let Some(status) = st.dedupe_status(conn_handle, seq) else {
        return false;
    };
    let active_seq = if status.is_terminal() {
        0
    } else {
        st.blocking_seq()
    };
    st.enqueue_ack(conn_handle, seq, status, active_seq);
    true
}

fn touch_error_detail(err: TouchError) -> u8 {
    match err {
        TouchError::NotReady => 1,
        TouchError::NoMemory => 2,
        TouchError::Notify(_) => 3,
    }
}

fn release_touch_if_down(st: &mut ControlState) {
    if !st.touch_down {
        return;
    }
    match ble::send_touch(TouchAction::Up) {
        Ok(()) => {
            st.touch_down = false;
        }
        Err(TouchError::NotReady) => {
            // The HID link is gone; the host drops active contacts on disconnect.
            st.touch_down = false;
        }
        Err(err) => warn!("control failed to release touch: {err}"),
    }
}

fn fail_active(st: &mut ControlState, active: ActiveCommand, err: TouchError) {
    let detail = touch_error_detail(err);
    warn!(
        "control gesture seq={} failed: {err} (detail={detail})",
        active.seq
    );
    release_touch_if_down(st);
    st.enqueue_event(active.owner, active.seq, TerminalStatus::Failed, detail);
    st.finish_dedupe(active.owner, active.seq, TerminalStatus::Failed);
}

fn ease(easing: Easing, p: f32) -> f32 {
    match easing {
        Easing::Linear => p,
        Easing::EaseIn => p * p,
        Easing::EaseOut => 1.0 - (1.0 - p) * (1.0 - p),
        Easing::EaseInOut => {
            if p < 0.5 {
                2.0 * p * p
            } else {
                1.0 - 2.0 * (1.0 - p) * (1.0 - p)
            }
        }
    }
}

fn swipe_point(
    x1: u16,
    y1: u16,
    x2: u16,
    y2: u16,
    easing: Easing,
    step: u16,
    steps: u16,
) -> (u16, u16) {
    let p = (step as f32 / steps as f32).clamp(0.0, 1.0);
    let t = ease(easing, p);
    let x = x1 as f32 + (x2 as f32 - x1 as f32) * t;
    let y = y1 as f32 + (y2 as f32 - y1 as f32) * t;
    let clamp = |value: f32| -> u16 { (value.round() as i32).clamp(0, 32767) as u16 };
    (clamp(x), clamp(y))
}

// ---------------------------------------------------------------------------
// Main-loop tick
// ---------------------------------------------------------------------------

/// Drive the control transport and input engine. Called from the main loop at a short
/// interval (about 2 ms) so atomic gestures keep firmware-local timing.
pub fn tick() {
    if RESET_PENDING.swap(false, Ordering::SeqCst) {
        lock(&RX_QUEUE).clear();
        lock(&DISCONNECT_QUEUE).clear();
        state().reset_after_host_reset();
    }
    drain_disconnects();
    let now = now_us();
    drain_rx(now);
    flush_pending_move();
    advance_gestures(now);
    flush_outbound();
}

fn drain_disconnects() {
    let mut disconnects = Vec::new();
    {
        let mut queue = lock(&DISCONNECT_QUEUE);
        while let Some(conn_handle) = queue.pop() {
            disconnects.push(conn_handle);
        }
    }
    if disconnects.is_empty() {
        return;
    }

    // Drop any buffered RX chunks from connections that already went away so a stale
    // command cannot execute after disconnect (or on a later reused handle).
    {
        let mut kept = Vec::new();
        let mut queue = lock(&RX_QUEUE);
        while let Some(chunk) = queue.pop() {
            if !disconnects.contains(&chunk.conn_handle) {
                kept.push(chunk);
            }
        }
        for chunk in kept {
            let _ = queue.push(chunk.conn_handle, &chunk.data[..chunk.len as usize]);
        }
    }

    let mut st = state();
    let mut need_release = false;
    for conn_handle in disconnects {
        st.peers.retain(|peer| peer.conn_handle != conn_handle);
        if st
            .active
            .as_ref()
            .is_some_and(|active| active.owner == conn_handle)
        {
            st.active = None;
            need_release = true;
        }
        if st
            .low
            .as_ref()
            .is_some_and(|low| low.owner == conn_handle)
        {
            st.low = None;
            need_release = true;
        }
    }
    if need_release {
        release_touch_if_down(&mut st);
    }
}

fn drain_rx(now: i64) {
    let mut chunks = Vec::new();
    {
        let mut queue = lock(&RX_QUEUE);
        while let Some(chunk) = queue.pop() {
            chunks.push(chunk);
        }
    }

    for chunk in chunks {
        let len = chunk.len as usize;
        if len == 0 {
            continue;
        }
        let mut events = Vec::new();
        {
            let mut st = state();
            let peer = st.peer_mut(chunk.conn_handle);
            peer.parser
                .feed(&chunk.data[..len], |event| events.push(event));
        }
        for event in events {
            match event {
                Ok(packet) => handle_packet(chunk.conn_handle, packet, now),
                Err(err) => warn!(
                    "control protocol parse error: conn={} err={err:?}",
                    chunk.conn_handle
                ),
            }
        }
    }
}

fn handle_packet(conn_handle: u16, packet: Packet, now: i64) {
    let kind = packet.kind();
    let seq = packet.seq();
    let message = match packet.message() {
        Ok(message) => message,
        Err(err) => {
            warn!(
                "control packet decode error: conn={conn_handle} kind={kind:?} seq={seq} err={err:?}"
            );
            if kind.is_reliable() && !kind.is_response() {
                let mut st = state();
                let active_seq = st.blocking_seq();
                st.enqueue_ack(conn_handle, seq, Status::Rejected, active_seq);
            }
            return;
        }
    };

    let mut st = state();
    match message {
        Message::Tap(cmd) => start_timed(
            &mut st,
            conn_handle,
            seq,
            ActiveKind::Tap {
                up_at_us: now + (cmd.duration_ms as i64).saturating_mul(1000),
            },
            cmd.x.get(),
            cmd.y.get(),
        ),
        Message::Hold(cmd) => start_timed(
            &mut st,
            conn_handle,
            seq,
            ActiveKind::Hold {
                up_at_us: now + (cmd.duration_ms as i64).saturating_mul(1000),
            },
            cmd.x.get(),
            cmd.y.get(),
        ),
        Message::Swipe(cmd) => handle_swipe(&mut st, conn_handle, seq, &cmd, now),
        Message::Down(cmd) => handle_down(&mut st, conn_handle, seq, &cmd),
        Message::Up(cmd) => handle_up(&mut st, conn_handle, seq, cmd.session_id),
        Message::Move(cmd) => handle_move(&mut st, conn_handle, cmd),
        Message::Abort => handle_cancel(&mut st, conn_handle, seq, TerminalStatus::Aborted),
        Message::Release => handle_cancel(&mut st, conn_handle, seq, TerminalStatus::Done),
        Message::SetBackend(cmd) => handle_set_backend(&mut st, conn_handle, seq, cmd.backend),
        Message::Ping(cmd) => handle_ping(&mut st, conn_handle, seq, cmd.nonce),
        Message::Ack(_) | Message::Event(_) | Message::Status(_) => {}
    }
}

fn start_timed(
    st: &mut ControlState,
    conn_handle: u16,
    seq: u32,
    kind: ActiveKind,
    x: u16,
    y: u16,
) {
    if replay_if_duplicate(st, conn_handle, seq) {
        return;
    }
    if let Some(active_seq) = st.busy_owner() {
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }
    if !st.claim_seq(conn_handle, seq) {
        let active_seq = st.blocking_seq();
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }

    st.enqueue_ack(conn_handle, seq, Status::AcceptedStarted, seq);
    match ble::send_touch(TouchAction::Down { x, y }) {
        Ok(()) => {
            st.touch_down = true;
            st.active = Some(ActiveCommand {
                seq,
                owner: conn_handle,
                kind,
            });
        }
        Err(err) => {
            let detail = touch_error_detail(err);
            warn!("control gesture seq={seq} down failed: {err}");
            st.enqueue_event(conn_handle, seq, TerminalStatus::Failed, detail);
            st.finish_dedupe(conn_handle, seq, TerminalStatus::Failed);
        }
    }
}

fn handle_swipe(
    st: &mut ControlState,
    conn_handle: u16,
    seq: u32,
    cmd: &protocol::Swipe,
    now: i64,
) {
    if replay_if_duplicate(st, conn_handle, seq) {
        return;
    }
    if let Some(active_seq) = st.busy_owner() {
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }
    if !st.claim_seq(conn_handle, seq) {
        let active_seq = st.blocking_seq();
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }

    let x1 = cmd.x1.get();
    let y1 = cmd.y1.get();
    let x2 = cmd.x2.get();
    let y2 = cmd.y2.get();
    st.enqueue_ack(conn_handle, seq, Status::AcceptedStarted, seq);
    match ble::send_touch(TouchAction::Down { x: x1, y: y1 }) {
        Ok(()) => {
            st.touch_down = true;
            st.active = Some(ActiveCommand {
                seq,
                owner: conn_handle,
                kind: ActiveKind::Swipe {
                    x1,
                    y1,
                    x2,
                    y2,
                    duration_us: (cmd.duration_ms as i64).saturating_mul(1000),
                    steps: cmd.steps.max(1),
                    easing: cmd.easing,
                    started_us: now,
                    last_step: 0,
                },
            });
        }
        Err(err) => {
            let detail = touch_error_detail(err);
            warn!("control swipe seq={seq} down failed: {err}");
            st.enqueue_event(conn_handle, seq, TerminalStatus::Failed, detail);
            st.finish_dedupe(conn_handle, seq, TerminalStatus::Failed);
        }
    }
}

fn handle_down(
    st: &mut ControlState,
    conn_handle: u16,
    seq: u32,
    cmd: &protocol::Down,
) {
    if replay_if_duplicate(st, conn_handle, seq) {
        return;
    }
    if let Some(active_seq) = st.busy_owner() {
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }
    if !st.claim_seq(conn_handle, seq) {
        let active_seq = st.blocking_seq();
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }

    let x = cmd.x.get();
    let y = cmd.y.get();
    st.enqueue_ack(conn_handle, seq, Status::AcceptedStarted, seq);
    match ble::send_touch(TouchAction::Down { x, y }) {
        Ok(()) => {
            st.touch_down = true;
            st.low = Some(LowSession {
                owner: conn_handle,
                session_id: cmd.session_id,
                down_seq: seq,
            });
            st.enqueue_event(conn_handle, seq, TerminalStatus::Done, 0);
            st.finish_dedupe(conn_handle, seq, TerminalStatus::Done);
        }
        Err(err) => {
            let detail = touch_error_detail(err);
            warn!("control down seq={seq} failed: {err}");
            st.enqueue_event(conn_handle, seq, TerminalStatus::Failed, detail);
            st.finish_dedupe(conn_handle, seq, TerminalStatus::Failed);
        }
    }
}

fn handle_up(st: &mut ControlState, conn_handle: u16, seq: u32, session_id: u32) {
    if replay_if_duplicate(st, conn_handle, seq) {
        return;
    }
    if let Some(active) = st.active.as_ref() {
        let active_seq = active.seq;
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }
    let Some(low) = st.low.as_ref() else {
        st.enqueue_ack(conn_handle, seq, Status::Rejected, 0);
        return;
    };
    if low.session_id != session_id {
        let active_seq = low.down_seq;
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }
    if !st.claim_seq(conn_handle, seq) {
        let active_seq = st.blocking_seq();
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }

    st.enqueue_ack(conn_handle, seq, Status::AcceptedStarted, seq);
    match ble::send_touch(TouchAction::Up) {
        Ok(()) => {
            st.touch_down = false;
            st.low = None;
            st.pending_move = None;
            st.enqueue_event(conn_handle, seq, TerminalStatus::Done, 0);
            st.finish_dedupe(conn_handle, seq, TerminalStatus::Done);
        }
        Err(err) => {
            let detail = touch_error_detail(err);
            warn!("control up seq={seq} failed: {err}");
            // Keep the low-level session open so a retry with a fresh sequence can release it.
            st.enqueue_event(conn_handle, seq, TerminalStatus::Failed, detail);
            st.finish_dedupe(conn_handle, seq, TerminalStatus::Failed);
        }
    }
}

fn handle_move(st: &mut ControlState, conn_handle: u16, cmd: protocol::Move) {
    let Some(low) = st.low.as_ref() else {
        return;
    };
    if low.owner != conn_handle || low.session_id != cmd.session_id || st.active.is_some() {
        return;
    }
    // Streaming latest-wins: overwrite any older coalesced move.
    st.pending_move = Some(PendingMove {
        session_id: cmd.session_id,
        x: cmd.x.get(),
        y: cmd.y.get(),
    });
}

fn handle_cancel(
    st: &mut ControlState,
    conn_handle: u16,
    seq: u32,
    terminal: TerminalStatus,
) {
    if replay_if_duplicate(st, conn_handle, seq) {
        return;
    }
    if !st.claim_seq(conn_handle, seq) {
        let active_seq = st.blocking_seq();
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }

    let active_seq = st.blocking_seq();
    st.enqueue_ack(conn_handle, seq, Status::AcceptedStarted, active_seq);

    if let Some(active) = st.active.take() {
        st.enqueue_event(active.owner, active.seq, TerminalStatus::Aborted, 0);
        st.finish_dedupe(active.owner, active.seq, TerminalStatus::Aborted);
    }
    if st.low.take().is_some() {
        st.pending_move = None;
    }
    release_touch_if_down(st);

    st.enqueue_event(conn_handle, seq, terminal, 0);
    st.finish_dedupe(conn_handle, seq, terminal);
}

fn handle_set_backend(
    st: &mut ControlState,
    conn_handle: u16,
    seq: u32,
    requested: Backend,
) {
    if replay_if_duplicate(st, conn_handle, seq) {
        return;
    }
    if let Some(active_seq) = st.busy_owner() {
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }
    if requested == Backend::UsbOtg {
        let active_seq = st.blocking_seq();
        st.enqueue_ack(conn_handle, seq, Status::Rejected, active_seq);
        return;
    }
    if !st.claim_seq(conn_handle, seq) {
        let active_seq = st.blocking_seq();
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }

    info!(
        "control backend selection: {:?} -> {:?}",
        st.backend, requested
    );
    st.backend = requested;
    st.enqueue_ack(conn_handle, seq, Status::AcceptedStarted, seq);
    st.enqueue_event(conn_handle, seq, TerminalStatus::Done, 0);
    st.finish_dedupe(conn_handle, seq, TerminalStatus::Done);
}

fn handle_ping(st: &mut ControlState, conn_handle: u16, seq: u32, nonce: u32) {
    if replay_if_duplicate(st, conn_handle, seq) {
        return;
    }
    if let Some(active_seq) = st.busy_owner() {
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }
    if !st.claim_seq(conn_handle, seq) {
        let active_seq = st.blocking_seq();
        st.enqueue_ack(conn_handle, seq, Status::Busy, active_seq);
        return;
    }

    info!("control ping seq={seq} nonce=0x{nonce:08x}");
    st.enqueue_ack(conn_handle, seq, Status::AcceptedStarted, seq);
    st.enqueue_event(conn_handle, seq, TerminalStatus::Done, 0);
    st.finish_dedupe(conn_handle, seq, TerminalStatus::Done);
}

fn flush_pending_move() {
    let mut st = state();
    let Some(pending) = st.pending_move.take() else {
        return;
    };
    let Some(low) = st.low.as_ref() else {
        return;
    };
    if low.session_id != pending.session_id || st.active.is_some() {
        return;
    }
    match ble::send_touch(TouchAction::Move {
        x: pending.x,
        y: pending.y,
    }) {
        Ok(()) => st.touch_down = true,
        Err(err) => warn!("control move notify failed: {err}"),
    }
}

fn advance_gestures(now: i64) {
    let mut st = state();
    let Some(mut active) = st.active.take() else {
        return;
    };
    let mut kind = active.kind;
    match &mut kind {
        ActiveKind::Tap { up_at_us } | ActiveKind::Hold { up_at_us } => {
            if now < *up_at_us {
                active.kind = kind;
                st.active = Some(active);
                return;
            }
            match ble::send_touch(TouchAction::Up) {
                Ok(()) => {
                    st.touch_down = false;
                    st.enqueue_event(active.owner, active.seq, TerminalStatus::Done, 0);
                    st.finish_dedupe(active.owner, active.seq, TerminalStatus::Done);
                }
                Err(err) => fail_active(&mut st, active, err),
            }
        }
        ActiveKind::Swipe {
            x1,
            y1,
            x2,
            y2,
            duration_us,
            steps,
            easing,
            started_us,
            last_step,
        } => {
            let elapsed = now.saturating_sub(*started_us);
            if elapsed >= *duration_us {
                if *last_step < *steps {
                    match ble::send_touch(TouchAction::Move {
                        x: *x2,
                        y: *y2,
                    }) {
                        Ok(()) => {
                            st.touch_down = true;
                            *last_step = *steps;
                        }
                        Err(err) => {
                            active.kind = kind;
                            fail_active(&mut st, active, err);
                            return;
                        }
                    }
                }
                match ble::send_touch(TouchAction::Up) {
                    Ok(()) => {
                        st.touch_down = false;
                        st.enqueue_event(active.owner, active.seq, TerminalStatus::Done, 0);
                        st.finish_dedupe(active.owner, active.seq, TerminalStatus::Done);
                    }
                    Err(err) => {
                        active.kind = kind;
                        fail_active(&mut st, active, err);
                    }
                }
            } else if *duration_us > 0 {
                let target = ((elapsed as u128 * *steps as u128) / *duration_us as u128) as u16;
                let target = min(target, *steps);
                if target > *last_step {
                    let (x, y) =
                        swipe_point(*x1, *y1, *x2, *y2, *easing, target, *steps);
                    match ble::send_touch(TouchAction::Move { x, y }) {
                        Ok(()) => {
                            st.touch_down = true;
                            *last_step = target;
                            active.kind = kind;
                            st.active = Some(active);
                        }
                        Err(err) => {
                            active.kind = kind;
                            fail_active(&mut st, active, err);
                        }
                    }
                } else {
                    active.kind = kind;
                    st.active = Some(active);
                }
            } else {
                active.kind = kind;
                st.active = Some(active);
            }
        }
    }
}

fn flush_outbound() {
    let mut st = state();
    for peer in st.peers.iter_mut() {
        if peer.out_offset >= peer.out.len() {
            peer.out.clear();
            peer.out_offset = 0;
            continue;
        }
        let Some(val_handle) = ble::control_route(peer.conn_handle) else {
            continue;
        };
        let mtu = ble::control_mtu(peer.conn_handle) as usize;
        let max_payload = mtu.saturating_sub(3).max(1);
        let mut chunks = 0usize;
        while peer.out_offset < peer.out.len() && chunks < MAX_CHUNKS_PER_TICK {
            let end = min(peer.out_offset + max_payload, peer.out.len());
            let chunk = &peer.out[peer.out_offset..end];
            match ble::notify_control(peer.conn_handle, val_handle, chunk) {
                Ok(()) => {
                    peer.out_offset = end;
                    chunks += 1;
                }
                Err(ControlNotifyError::NoMemory) => {
                    warn!("control notify mbuf allocation failed conn={}", peer.conn_handle);
                    break;
                }
                Err(ControlNotifyError::Notify(rc)) => {
                    warn!(
                        "control notify failed conn={} rc={rc}",
                        peer.conn_handle
                    );
                    break;
                }
            }
        }
        peer.compact_out();
    }
}
