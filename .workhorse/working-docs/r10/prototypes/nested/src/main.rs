use bytes::{Bytes, BytesMut};
use noq::{
    AsyncUdpSocket, Connection, Endpoint, EndpointConfig, PathStatus, TransportConfig, UdpSender,
    congestion,
    udp::{RecvMeta, Transmit},
};
use rand::{Rng, SeedableRng, rngs::StdRng};
use std::{
    collections::HashMap,
    io::{self, IoSliceMut},
    net::SocketAddr,
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::{
    sync::mpsc,
    time::{Instant, sleep, sleep_until, timeout},
};

type Pkt = (SocketAddr, Bytes);
type Sink = Arc<dyn Fn(Pkt) + Send + Sync>;
#[derive(Clone, Copy, Debug)]
struct P {
    mbps: f64,
    delay: u64,
    loss: f64,
    mtu: usize,
}
struct Link {
    p: P,
    st: Mutex<(Instant, StdRng)>,
    tx: mpsc::UnboundedSender<(Instant, Pkt)>,
    down: AtomicBool,
    pk: AtomicU64,
    by: AtomicU64,
    qdrop: AtomicU64,
}
impl Link {
    fn new(p: P, seed: u64, sink: Sink) -> Arc<Self> {
        let (tx, mut rx) = mpsc::unbounded_channel::<(Instant, Pkt)>();
        tokio::spawn(async move {
            while let Some((t, k)) = rx.recv().await {
                sleep_until(t).await;
                sink(k)
            }
        });
        Arc::new(Link {
            p,
            st: Mutex::new((Instant::now(), StdRng::seed_from_u64(seed))),
            tx,
            down: false.into(),
            pk: 0.into(),
            by: 0.into(),
            qdrop: 0.into(),
        })
    }
    fn push(&self, k: Pkt) {
        if self.down.load(Relaxed) || k.1.len() > self.p.mtu {
            return;
        }
        let mut s = self.st.lock().unwrap();
        let now = Instant::now();
        let start = s.0.max(now);
        if start - now > Duration::from_millis(100) {
            self.qdrop.fetch_add(1, Relaxed);
            return;
        } // 100 ms drop-tail queue
        s.0 = start + Duration::from_secs_f64((k.1.len() + 28) as f64 * 8.0 / (self.p.mbps * 1e6));
        self.pk.fetch_add(1, Relaxed);
        self.by.fetch_add(k.1.len() as u64 + 28, Relaxed);
        if s.1.random::<f64>() < self.p.loss {
            return;
        }
        let _ = self.tx.send((s.0 + Duration::from_millis(self.p.delay), k));
    }
}
type Routes = Arc<Mutex<HashMap<SocketAddr, Sink>>>;
struct Sock {
    me: SocketAddr,
    rx: mpsc::UnboundedReceiver<Pkt>,
    routes: Routes,
}
struct Snd {
    me: SocketAddr,
    routes: Routes,
}
impl std::fmt::Debug for Sock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Sock")
    }
}
impl std::fmt::Debug for Snd {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Snd")
    }
}
impl AsyncUdpSocket for Sock {
    fn create_sender(&self) -> Pin<Box<dyn UdpSender>> {
        Box::pin(Snd {
            me: self.me,
            routes: self.routes.clone(),
        })
    }
    fn poll_recv(
        &mut self,
        cx: &mut Context<'_>,
        bufs: &mut [IoSliceMut<'_>],
        meta: &mut [RecvMeta],
    ) -> Poll<io::Result<usize>> {
        let mut n = 0;
        while n < bufs.len() {
            match self.rx.poll_recv(cx) {
                Poll::Ready(Some((a, d))) => {
                    bufs[n][..d.len()].copy_from_slice(&d);
                    let mut m = RecvMeta::default();
                    m.addr = a;
                    m.len = d.len();
                    m.stride = d.len();
                    meta[n] = m;
                    n += 1
                }
                Poll::Ready(None) => break,
                Poll::Pending => break,
            }
        }
        if n > 0 {
            Poll::Ready(Ok(n))
        } else {
            Poll::Pending
        }
    }
    fn local_addr(&self) -> io::Result<SocketAddr> {
        Ok(self.me)
    }
    fn may_fragment(&self) -> bool {
        false
    }
}
impl UdpSender for Snd {
    fn poll_send(
        self: Pin<&mut Self>,
        t: &Transmit<'_>,
        _: &mut Context<'_>,
    ) -> Poll<io::Result<()>> {
        let r = self.routes.lock().unwrap().get(&t.destination).cloned();
        if let Some(r) = r {
            r((self.me, Bytes::copy_from_slice(t.contents)))
        }
        Poll::Ready(Ok(()))
    }
}
struct Node {
    ep: Endpoint,
    tx: mpsc::UnboundedSender<Pkt>,
    routes: Routes,
}
#[derive(Clone)]
struct Cfg {
    s: noq::ServerConfig,
    c: noq::ClientConfig,
}
fn cfg(bbr: bool, dgbuf: usize) -> Cfg {
    let k = rcgen::generate_simple_self_signed(vec!["n".into()]).unwrap();
    let cert = k.cert.der().clone();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let mut t = TransportConfig::default();
    if bbr {
        t.congestion_controller_factory(Arc::new(congestion::Bbr3Config::default()));
    }
    t.max_concurrent_multipath_paths(4)
        .datagram_send_buffer_size(dgbuf)
        .datagram_receive_buffer_size(Some(4 << 20))
        .keep_alive_interval(Some(Duration::from_secs(1)));
    t.default_path_keep_alive_interval(Some(Duration::from_millis(500)))
        .default_path_max_idle_timeout(Some(Duration::from_secs(3)));
    let t = Arc::new(t);
    let mut s = noq::ServerConfig::with_single_cert(
        vec![cert],
        rustls::pki_types::PrivateKeyDer::Pkcs8(k.signing_key.serialize_der().into()),
    )
    .unwrap();
    s.transport_config(t.clone());
    let mut c = noq::ClientConfig::with_root_certificates(Arc::new(roots)).unwrap();
    c.transport_config(t);
    Cfg { s, c }
}
fn cfg_mtu() -> Cfg {
    let mut c = cfg(false, 1 << 20);
    let mut t = TransportConfig::default();
    let mut m = noq::MtuDiscoveryConfig::default();
    m.minimum_change(1);
    t.mtu_discovery_config(Some(m));
    let t = Arc::new(t);
    c.s.transport_config(t.clone());
    c.c.transport_config(t);
    c
}
fn a(n: u16) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, 1], n))
}
fn node(me: SocketAddr, c: &Cfg) -> Node {
    let (tx, rx) = mpsc::unbounded_channel();
    let routes = Routes::default();
    let ep = Endpoint::new_with_abstract_socket(
        EndpointConfig::default(),
        Some(c.s.clone()),
        Box::new(Sock {
            me,
            rx,
            routes: routes.clone(),
        }),
        noq::default_runtime().unwrap(),
    )
    .unwrap();
    Node { ep, tx, routes }
}
fn into(n: &Node) -> Sink {
    let t = n.tx.clone();
    Arc::new(move |k| {
        let _ = t.send(k);
    })
}
fn via(l: Arc<Link>) -> Sink {
    Arc::new(move |k| l.push(k))
}
// Join two nodes through `ps` links in a row, as an ordinary router path would. Returns (forward, reverse) links.
fn wire(
    x: &Node,
    xa: SocketAddr,
    y: &Node,
    ya: SocketAddr,
    ps: &[P],
    seed: u64,
) -> (Vec<Arc<Link>>, Vec<Arc<Link>>) {
    let mk = |dst: &Node, s0: u64| {
        let mut v = vec![];
        let mut sink = into(dst);
        for (i, p) in ps.iter().enumerate().rev() {
            let l = Link::new(*p, s0 + i as u64, sink);
            sink = via(l.clone());
            v.push(l)
        }
        v.reverse();
        (v, sink)
    };
    let (f, fs) = mk(y, seed * 1000 + 1);
    let (r, rs) = mk(x, seed * 1000 + 501);
    x.routes.lock().unwrap().insert(ya, fs);
    y.routes.lock().unwrap().insert(xa, rs);
    (f, r)
}
async fn join(
    x: &Node,
    y: &Node,
    ya: SocketAddr,
    c: &Cfg,
) -> anyhow::Result<(Connection, Connection)> {
    let e = y.ep.clone();
    let h = tokio::spawn(async move { e.accept().await.unwrap().await });
    let k = timeout(
        Duration::from_secs(8),
        x.ep.connect_with(c.c.clone(), ya, "n")?,
    )
    .await??;
    Ok((k, timeout(Duration::from_secs(8), h).await???))
}
struct Relay {
    near: Connection,
    far: Connection,
    links: (Vec<Arc<Link>>, Vec<Arc<Link>>),
    keep: Vec<Node>,
    dropped: Arc<AtomicU64>,
}
// One hop connection per link, with relays copying datagrams between neighbours.
async fn relay(ps: &[P], c: &Cfg, seed: u64) -> anyhow::Result<Relay> {
    let n: Vec<Node> = (0..=ps.len()).map(|i| node(a(100 + i as u16), c)).collect();
    let (mut lf, mut lr, mut cs) = (vec![], vec![], vec![]);
    let dropped = Arc::new(AtomicU64::new(0));
    for i in 0..ps.len() {
        let (f, r) = wire(
            &n[i],
            a(100 + i as u16),
            &n[i + 1],
            a(101 + i as u16),
            &ps[i..=i],
            seed * 10 + i as u64,
        );
        lf.extend(f);
        lr.extend(r);
        let mut got = None;
        for _ in 0..3 {
            if let Ok(x) = join(&n[i], &n[i + 1], a(101 + i as u16), c).await {
                got = Some(x);
                break;
            }
        }
        cs.push(got.ok_or(anyhow::anyhow!("hop"))?)
    }
    for w in cs.windows(2) {
        for (x, y) in [
            (w[0].1.clone(), w[1].0.clone()),
            (w[1].0.clone(), w[0].1.clone()),
        ] {
            let d = dropped.clone();
            tokio::spawn(async move {
                while let Ok(b) = x.read_datagram().await {
                    if y.send_datagram(b).is_err() {
                        d.fetch_add(1, Relaxed);
                    }
                }
            });
        }
    }
    Ok(Relay {
        near: cs[0].0.clone(),
        far: cs.last().unwrap().1.clone(),
        links: (lf, lr),
        keep: n,
        dropped,
    })
}
const HDR: usize = 9; // room for a peer id and hop count
fn attach(x: &Node, xv: SocketAddr, y: &Node, yv: SocketAddr, r: &Relay) {
    for (from, to, con, back) in [(x, yv, &r.near, xv), (y, xv, &r.far, yv)] {
        let c = con.clone();
        let me_peer = to;
        from.routes.lock().unwrap().insert(
            to,
            Arc::new(move |(_, d): Pkt| {
                let mut b = BytesMut::with_capacity(d.len() + HDR);
                b.extend_from_slice(&[0; HDR]);
                b.extend_from_slice(&d);
                let _ = c.send_datagram(b.freeze());
            }),
        );
        let c = con.clone();
        let t = from.tx.clone();
        let _ = back;
        tokio::spawn(async move {
            while let Ok(b) = c.read_datagram().await {
                let _ = t.send((me_peer, b.slice(HDR..)));
            }
        });
    }
}
fn sum(v: &[Arc<Link>]) -> (u64, u64) {
    (
        v.iter().map(|l| l.pk.load(Relaxed)).sum(),
        v.iter().map(|l| l.by.load(Relaxed)).sum(),
    )
}
async fn pump(tx: &Connection, rx: &Connection) -> Arc<AtomicU64> {
    let got = Arc::new(AtomicU64::new(0));
    let (g, r) = (got.clone(), rx.clone());
    tokio::spawn(async move {
        while let Ok(mut s) = r.accept_uni().await {
            let g = g.clone();
            tokio::spawn(async move {
                while let Ok(Some(c)) = s.read_chunk(65536).await {
                    g.fetch_add(c.len() as u64, Relaxed);
                }
            });
        }
    });
    let t = tx.clone();
    tokio::spawn(async move {
        let mut s = t.open_uni().await.unwrap();
        let b = vec![1u8; 32768];
        while s.write_all(&b).await.is_ok() {}
    });
    got
}
struct R {
    mbps: f64,
    rtt: f64,
    fpk: f64,
    rpk: f64,
    wire: f64,
    conn_ms: f64,
}
async fn bulk(
    nested: bool,
    ps: Vec<P>,
    bbr: bool,
    innerbbr: bool,
    dgbuf: usize,
    seed: u64,
    secs: u64,
) -> anyhow::Result<R> {
    let (c, ci) = (cfg(bbr, dgbuf), cfg(innerbbr, dgbuf));
    let (x, y) = (node(a(1), &ci), node(a(2), &ci));
    let (links, _r);
    if nested {
        let r = relay(&ps, &c, seed).await?;
        let t0 = Instant::now();
        while r.near.max_datagram_size().unwrap_or(0) < 1200 + HDR
            || r.far.max_datagram_size().unwrap_or(0) < 1200 + HDR
        {
            sleep(Duration::from_millis(5)).await;
            if t0.elapsed() > Duration::from_secs(8) {
                anyhow::bail!("hop datagram room {:?}", r.near.max_datagram_size())
            }
        }
        attach(&x, a(1), &y, a(2), &r);
        links = (r.links.0.clone(), r.links.1.clone());
        _r = Some(r)
    } else {
        links = wire(&x, a(1), &y, a(2), &ps, seed);
        _r = None
    }
    let t0 = Instant::now();
    let (cx, cy) = join(&x, &y, a(2), &ci).await?;
    let conn_ms = t0.elapsed().as_secs_f64() * 1e3;
    let g = pump(&cx, &cy).await;
    sleep(Duration::from_secs(3)).await;
    let (b0, f0, r0) = (g.load(Relaxed), sum(&links.0), sum(&links.1));
    let t = Instant::now();
    let mut rt = vec![];
    while t.elapsed() < Duration::from_secs(secs) {
        sleep(Duration::from_millis(100)).await;
        rt.push(cx.rtt(noq::PathId::ZERO).unwrap_or_default().as_secs_f64() * 1e3)
    }
    let el = t.elapsed().as_secs_f64();
    let (b1, f1, r1) = (g.load(Relaxed), sum(&links.0), sum(&links.1));
    rt.sort_by(f64::total_cmp);
    let mb = (b1 - b0) as f64 / 1e6;
    let h = ps.len() as f64;
    Ok(R {
        mbps: mb * 8.0 / el,
        rtt: rt[rt.len() / 2],
        fpk: (f1.0 - f0.0) as f64 / mb / h,
        rpk: (r1.0 - r0.0) as f64 / mb / h,
        wire: (f1.1 - f0.1 + r1.1 - r0.1) as f64 / 1e6 / mb / h,
        conn_ms,
    })
}
async fn mtu(fine: bool) {
    println!("link UDP payload | hop datagram room | inner connects");
    for m in [1200, 1240, 1246, 1247, 1248, 1250, 1252, 1260, 1452] {
        let p = P {
            mbps: 20.,
            delay: 5,
            loss: 0.,
            mtu: m,
        };
        let c = if fine { cfg_mtu() } else { cfg(false, 1 << 20) };
        let r = match relay(&[p, p], &c, 1).await {
            Ok(r) => r,
            Err(e) => {
                println!("{m} hop failed {e}");
                continue;
            }
        };
        sleep(Duration::from_millis(1500)).await;
        let room = r.near.max_datagram_size();
        let (x, y) = (node(a(1), &c), node(a(2), &c));
        attach(&x, a(1), &y, a(2), &r);
        let ok = timeout(Duration::from_secs(3), join(&x, &y, a(2), &c)).await;
        println!("{m} | {room:?} | {}", matches!(ok, Ok(Ok(_))));
    }
}

// What the mesh would do for itself: mirror the peer's path status, and stop preferring a path that has gone quiet.
fn policy(c: Connection, prefer: SocketAddr, quiet: Duration, close: bool, log: String) {
    let (c2, l2) = (c.clone(), log.clone());
    tokio::spawn(async move {
        use tokio_stream::StreamExt;
        let mut ev = c2.path_events();
        let t = Instant::now();
        while let Some(e) = ev.next().await {
            if let Ok(e) = e {
                match e {
                    noq::PathEvent::Discarded { .. } => {}
                    noq::PathEvent::RemoteStatus { .. } => {}
                    e => println!("  {l2} +{:.1}s {e:?}", t.elapsed().as_secs_f64()),
                }
            }
        }
    });
    tokio::spawn(async move {
        let mut seen: HashMap<u32, (u64, Instant)> = HashMap::new();
        let _ = log;
        loop {
            sleep(Duration::from_millis(25)).await;
            if c.close_reason().is_some() {
                break;
            }
            for id in 0..12u32 {
                let pid = noq::PathId::from(id);
                let Some(p) = c.path(pid) else { continue };
                let n = p.stats().udp_rx.datagrams;
                let e = seen.entry(id).or_insert((n, Instant::now()));
                if n != e.0 {
                    *e = (n, Instant::now())
                }
                let live = e.1.elapsed() < quiet;
                if close
                    && !live
                    && (0..12u32).any(|o| o != id && c.path(noq::PathId::from(o)).is_some())
                {
                    let _ = p.close();
                    continue;
                }
                let want = if p.remote_address().ok() == Some(prefer) && e.1.elapsed() < quiet {
                    PathStatus::Available
                } else {
                    PathStatus::Backup
                };
                if p.status().ok() != Some(want) {
                    let _ = p.set_status(want);
                }
            }
        }
    });
}
async fn failover(
    quiet: u64,
    idle: u64,
    close: bool,
    label: &str,
    seed: u64,
) -> anyhow::Result<()> {
    let p = P {
        mbps: 20.,
        delay: 10,
        loss: 0.,
        mtu: 1472,
    };
    let hopc = cfg(false, 32 << 10);
    let mut c = cfg(false, 128 << 10);
    let mut t = TransportConfig::default();
    t.max_concurrent_multipath_paths(6)
        .keep_alive_interval(Some(Duration::from_millis(500)))
        .default_path_keep_alive_interval(Some(Duration::from_millis(100)))
        .default_path_max_idle_timeout(Some(Duration::from_secs(idle)));
    let t = Arc::new(t);
    c.s.transport_config(t.clone());
    c.c.transport_config(t);
    let (x, y) = (node(a(1), &c), node(a(2), &c));
    let d = wire(&x, a(1), &y, a(2), &[p], seed);
    let (cx, cy) = join(&x, &y, a(2), &c).await?;
    let r = relay(&[p, p], &hopc, seed).await?;
    sleep(Duration::from_millis(800)).await;
    attach(&x, a(11), &y, a(12), &r);
    timeout(
        Duration::from_secs(5),
        cx.open_path(a(12), PathStatus::Backup),
    )
    .await??;
    policy(
        cx.clone(),
        a(2),
        Duration::from_millis(quiet),
        close,
        format!("{label} client"),
    );
    policy(
        cy.clone(),
        a(1),
        Duration::from_millis(quiet),
        close,
        format!("{label} server"),
    );
    sleep(Duration::from_millis(300)).await;
    let g = pump(&cx, &cy).await;
    let t0 = Instant::now();
    let (mut last, mut last_t, mut worst, mut phase) = (0u64, Instant::now(), Duration::ZERO, 0);
    let mut mark = (0u64, 0u64, 0u64);
    let rel = |r: &Relay| sum(&r.links.0).1;
    let dir = |d: &(Vec<Arc<Link>>, Vec<Arc<Link>>)| sum(&d.0).1;
    loop {
        sleep(Duration::from_millis(5)).await;
        let n = g.load(Relaxed);
        if n != last {
            worst = worst.max(last_t.elapsed());
            last = n;
            last_t = Instant::now()
        }
        let e = t0.elapsed().as_secs();
        let np = if e < 5 {
            0
        } else if e < 15 {
            1
        } else if e < 25 {
            2
        } else {
            3
        };
        if np != phase {
            let now = (n, dir(&d), rel(&r));
            let dur = if phase == 0 { 5. } else { 10. };
            println!(
                "[{label}] {}: {:.1} Mbit/s, longest stall {} ms, direct {:.1} MB, relay links {:.1} MB, closed={:?}",
                ["direct up", "direct cut", "direct restored"][phase],
                (now.0 - mark.0) as f64 * 8e-6 / dur,
                worst.max(last_t.elapsed()).as_millis(),
                (now.1 - mark.1) as f64 / 1e6,
                (now.2 - mark.2) as f64 / 1e6,
                cx.close_reason()
            );
            mark = now;
            worst = Duration::ZERO;
            last_t = Instant::now();
            phase = np;
            if np == 1 {
                for l in d.0.iter().chain(&d.1) {
                    l.down.store(true, Relaxed)
                }
            }
            if np == 2 {
                for l in d.0.iter().chain(&d.1) {
                    l.down.store(false, Relaxed)
                }
                let c2 = cx.clone();
                let lb = label.to_string();
                tokio::spawn(async move {
                    for _ in 0..8 {
                        match timeout(
                            Duration::from_secs(2),
                            c2.open_path_ensure(a(2), PathStatus::Available),
                        )
                        .await
                        {
                            Ok(Ok(p)) => {
                                println!("[{lb}] direct path is id {:?}", p.id());
                                break;
                            }
                            e => println!("[{lb}] reopen: {e:?}"),
                        }
                        sleep(Duration::from_millis(500)).await
                    }
                });
            }
            if np == 3 {
                break;
            }
        }
    }
    let _ = (r.keep.len(), r.dropped.load(Relaxed));
    Ok(())
}
#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    match std::env::args().nth(1).as_deref() {
        Some("mtu") => mtu(false).await,
        Some("mtufine") => mtu(true).await,
        Some("fail") => {
            let (p, q, r) = tokio::join!(
                failover(400, 30, true, "close400", 1),
                failover(1000, 30, true, "close1000", 2),
                failover(100000, 3, false, "noqonly3", 3)
            );
            p?;
            q?;
            r?
        }
        Some("smoke") => {
            for n in [false, true] {
                let r = bulk(
                    n,
                    vec![
                        P {
                            mbps: 20.,
                            delay: 10,
                            loss: 0.,
                            mtu: 1472
                        };
                        2
                    ],
                    false,
                    false,
                    1 << 20,
                    1,
                    4,
                )
                .await?;
                println!(
                    "nested={n} {:.1} Mbit/s rtt {:.0} fwd {:.0}/MB rev {:.0}/MB wire {:.3} connect {:.0}ms",
                    r.mbps, r.rtt, r.fpk, r.rpk, r.wire, r.conn_ms
                )
            }
        }
        Some("stall") => {
            let big = std::env::args().nth(2).as_deref() == Some("big");
            let mut js = vec![];
            for s in 1..=20u64 {
                js.push(tokio::spawn(async move {
                    sleep(Duration::from_millis(s * 150)).await;
                    (
                        s,
                        bulk(
                            true,
                            vec![
                                P {
                                    mbps: 20.,
                                    delay: 10,
                                    loss: 0.,
                                    mtu: 1472
                                };
                                4
                            ],
                            false,
                            false,
                            if big { 1 << 20 } else { 32 << 10 },
                            s,
                            8,
                        )
                        .await,
                    )
                }));
            }
            for j in js {
                let (s, r) = j.await?;
                match r {
                    Ok(r) => println!("seed {s} {:.2} rtt {:.0} fwd {:.0}", r.mbps, r.rtt, r.fpk),
                    Err(e) => println!("seed {s} ERR {e}"),
                }
            }
        }
        _ => {
            let sem = Arc::new(tokio::sync::Semaphore::new(12));
            let mut js = vec![];
            for (nm, mb, dl, ls) in [
                ("good", 20., 10, 0.),
                ("lossy", 20., 10, 0.01),
                ("poor", 2., 50, 0.02),
            ] {
                for h in [1usize, 2, 4] {
                    for (mode, nested, o, i, buf) in [
                        ("plain cubic", false, false, false, 1 << 20),
                        ("plain bbr3", false, true, true, 1 << 20),
                        ("nested cubic/cubic big queue", true, false, false, 1 << 20),
                        (
                            "nested cubic/cubic small queue",
                            true,
                            false,
                            false,
                            32 << 10,
                        ),
                        ("nested bbr3/bbr3 small queue", true, true, true, 32 << 10),
                        ("nested bbr3 hop, cubic inner", true, true, false, 32 << 10),
                    ] {
                        let sem = sem.clone();
                        js.push(tokio::spawn(async move { let mut v = vec![]; let mut errs = 0; for s in 1..=3 { let _p = sem.acquire().await.unwrap(); match bulk(nested, vec![P { mbps: mb, delay: dl, loss: ls, mtu: 1472 }; h], o, i, buf, s, 8).await { Ok(r) => v.push(r), Err(_) => errs += 1 } }
                    let m = |f: fn(&R) -> f64| { let mut x: Vec<f64> = v.iter().map(f).collect(); x.sort_by(f64::total_cmp); if x.is_empty() { f64::NAN } else { x[x.len() / 2] } };
                    format!("{nm:6}|{h}|{mode:32}|{:6.2} Mbit/s ({:.2}-{:.2})|rtt {:5.0}|fwd/MB {:5.0}|rev/MB {:5.0}|wire {:.3}|connect {:4.0}|err {errs}", m(|r| r.mbps), v.iter().map(|r| r.mbps).fold(f64::MAX, f64::min), v.iter().map(|r| r.mbps).fold(0., f64::max), m(|r| r.rtt), m(|r| r.fpk), m(|r| r.rpk), m(|r| r.wire), m(|r| r.conn_ms)) }))
                    }
                }
            }
            for j in js {
                println!("{}", j.await?)
            }
        }
    }
    Ok(())
}
