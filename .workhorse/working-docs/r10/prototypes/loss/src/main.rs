// What hiding some losses from BBR3 does, on `noq` 1.7.0 as released. The clock is paused, so how
// busy the machine is changes nothing.
//   cargo run --release -- solo|burst|share|stalls <seeds> <threads> ["kind,kind"]
// COOL is how many seconds a connection that dropped its packet size waits to try a larger one.
// `congestion.rs` is grove's, with the round trip fault worked around and `Policy` added.
mod congestion;
use congestion::{Pacing, Policy};
use bytes::{Bytes, BytesMut};
use noq::{
    AsyncUdpSocket, Connection, Endpoint, EndpointConfig, TransportConfig, UdpSender,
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
    queue: u64,
    burst: f64,
}
struct Link {
    p: P,
    st: Mutex<(Instant, StdRng, bool)>,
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
            st: Mutex::new((Instant::now(), StdRng::seed_from_u64(seed), false)),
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
        if start - now > Duration::from_millis(self.p.queue) {
            self.qdrop.fetch_add(1, Relaxed);
            return;
        } // 100 ms drop-tail queue
        s.0 = start + Duration::from_secs_f64((k.1.len() + 28) as f64 * 8.0 / (self.p.mbps * 1e6));
        self.pk.fetch_add(1, Relaxed);
        self.by.fetch_add(k.1.len() as u64 + 28, Relaxed);
        // Losses come in runs of `burst` packets on average.
        let chance = if s.2 { 1.0 - 1.0 / self.p.burst } else { self.p.loss / self.p.burst / (1.0 - self.p.loss) };
        s.2 = s.1.random::<f64>() < chance;
        if s.2 {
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
fn cfg(ctl: Option<Policy>, dgbuf: usize) -> Cfg {
    let k = rcgen::generate_simple_self_signed(vec!["n".into()]).unwrap();
    let cert = k.cert.der().clone();
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let mut t = TransportConfig::default();
    if let Some(p) = ctl {
        t.congestion_controller_factory(Arc::new(Pacing(Arc::default(), p)));
    }
    let mut d = noq::MtuDiscoveryConfig::default();
    d.minimum_change(1).black_hole_cooldown(Duration::from_secs(std::env::var("COOL").ok().and_then(|c| c.parse().ok()).unwrap_or(60)));
    t.mtu_discovery_config(Some(d));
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
#[expect(dead_code, reason = "they are kept so that the relay goes on running")]
struct Relay {
    near: Connection,
    far: Connection,
    links: (Vec<Arc<Link>>, Vec<Arc<Link>>),
    keep: Vec<Node>,
    hops: Vec<Connection>,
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
        hops: cs.iter().flat_map(|(x, y)| [x.clone(), y.clone()]).collect(),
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
const SETTLE: u64 = 3;
fn p(loss: f64, queue: u64, burst: f64) -> P {
    P { mbps: 10., delay: 30, loss, mtu: 1472, queue, burst }
}
#[derive(Clone, Copy, Default)]
struct Out { mbps: f64, rtt: f64, rtt95: f64, holes: u64, mtu: u64, other: f64 }
fn holes(c: &[Connection]) -> (u64, u64) {
    let s: Vec<_> = c.iter().filter_map(|c| c.path_stats(noq::PathId::ZERO)).collect();
    (s.iter().map(|s| s.black_holes_detected).sum(), s.iter().map(|s| s.current_mtu as u64).min().unwrap_or(0))
}
async fn measure(cx: &Connection, g: &Arc<AtomicU64>, o: Option<&Arc<AtomicU64>>, secs: u64) -> Out {
    sleep(Duration::from_secs(SETTLE)).await;
    let (b0, o0) = (g.load(Relaxed), o.map_or(0, |o| o.load(Relaxed)));
    let mut rt = vec![];
    for _ in 0..secs * 20 {
        sleep(Duration::from_millis(50)).await;
        rt.push(cx.rtt(noq::PathId::ZERO).unwrap_or_default().as_secs_f64() * 1e3)
    }
    rt.sort_by(f64::total_cmp);
    let f = |a: u64, b: u64| (a - b) as f64 * 8e-6 / secs as f64;
    Out { mbps: f(g.load(Relaxed), b0), other: o.map_or(0., |o| f(o.load(Relaxed), o0)), rtt: rt[rt.len() / 2], rtt95: rt[rt.len() * 95 / 100], ..Out::default() }
}
// One connection alone, over `n` links, nested in hops or not.
async fn solo(ctl: Option<Policy>, n: usize, nested: bool, l: P, seed: u64, secs: u64) -> anyhow::Result<Out> {
    let c = cfg(ctl, 128 << 10);
    let (x, y) = (node(a(1), &c), node(a(2), &c));
    let mut keep = None;
    if nested {
        let r = relay(&vec![l; n], &c, seed).await?;
        sleep(Duration::from_secs(2)).await;
        attach(&x, a(1), &y, a(2), &r);
        keep = Some(r)
    } else {
        wire(&x, a(1), &y, a(2), &vec![l; n], seed);
    }
    let (cx, cy) = join(&x, &y, a(2), &c).await?;
    let g = pump(&cx, &cy).await;
    let mut o = measure(&cx, &g, None, secs).await;
    let all = match &keep { Some(r) => r.hops.clone(), None => vec![cx.clone(), cy.clone()] };
    (o.holes, o.mtu) = holes(&all);
    Ok(o)
}
// Two connections between different machines, sharing one link each way.
async fn share(one: Option<Policy>, two: Option<Policy>, l: P, seed: u64, secs: u64) -> anyhow::Result<Out> {
    let (c, d) = (cfg(one, 1 << 20), cfg(two, 1 << 20));
    let (x, y, z, w) = (node(a(1), &c), node(a(2), &c), node(a(3), &d), node(a(4), &d));
    for (from, to, s) in [([&x, &z], [&y, &w], 1), ([&y, &w], [&x, &z], 501)] {
        let (i, j) = (into(to[0]), into(to[1]));
        let first = from[0].ep.local_addr().unwrap();
        let shared = via(Link::new(l, seed * 1000 + s, Arc::new(move |k: Pkt| if k.0 == first { i(k) } else { j(k) })));
        for (f, t) in from.iter().zip(to) {
            f.routes.lock().unwrap().insert(t.ep.local_addr().unwrap(), shared.clone());
        }
    }
    let (cz, cw) = join(&z, &w, a(4), &d).await?;
    let h = pump(&cz, &cw).await;
    sleep(Duration::from_secs(2)).await; // the other is already going
    let (cx, cy) = join(&x, &y, a(2), &c).await?;
    let g = pump(&cx, &cy).await;
    Ok(measure(&cx, &g, Some(&h), secs).await)
}
// How long one connection through a hop goes without anything arriving, over some minutes.
async fn stalls(ctl: Option<Policy>, l: P, seed: u64, secs: u64) -> anyhow::Result<Out> {
    let c = cfg(ctl, 128 << 10);
    let (x, y) = (node(a(1), &c), node(a(2), &c));
    let r = relay(&[l], &c, seed).await?;
    sleep(Duration::from_secs(2)).await;
    attach(&x, a(1), &y, a(2), &r);
    let (cx, cy) = join(&x, &y, a(2), &c).await?;
    let g = pump(&cx, &cy).await;
    let (t, mut last, mut at, mut worst) = (Instant::now(), 0, Instant::now(), Duration::ZERO);
    while t.elapsed() < Duration::from_secs(secs) && cx.close_reason().is_none() {
        sleep(Duration::from_millis(100)).await;
        let n = g.load(Relaxed);
        if n != last { (last, at) = (n, Instant::now()) }
        worst = worst.max(at.elapsed());
    }
    let (holes, mtu) = holes(&r.hops);
    Ok(Out { mbps: last as f64 * 8e-6 / secs as f64, rtt: worst.as_secs_f64() * 1e3, rtt95: 0., other: f64::from(cx.close_reason().is_some() as u8), holes, mtu })
}
const KINDS: [(&str, Option<Policy>); 7] = [
    ("cubic", None), ("bbr now", Some(Policy::All)), ("1 in 5", Some(Policy::OneIn(5))), ("1 in 10", Some(Policy::OneIn(10))),
    ("over 5%", Some(Policy::Over(0.05))), ("over 10%", Some(Policy::Over(0.1))), ("over 20%", Some(Policy::Over(0.2))),
];
type Job = (String, Box<dyn Fn() -> Pin<Box<dyn Future<Output = anyhow::Result<Out>>>> + Send + Sync>);
fn main() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let arg = |n: usize| std::env::args().nth(n).unwrap_or_default();
    let (mode, seeds, threads) = (arg(1), arg(2).parse::<u64>().unwrap(), arg(3).parse::<usize>().unwrap());
    let only = arg(4);
    let mut jobs: Vec<Job> = vec![];
    for (name, k) in KINDS {
        if !only.is_empty() && !only.split(',').any(|o| o == name) { continue }
        for s in 1..=seeds {
            match mode.as_str() {
                "solo" | "burst" => for (n, nested) in [(1, false), (1, true), (2, true)] {
                    for loss in [0., 0.01, 0.03, 0.05, 0.08, 0.15] {
                        let l = p(loss, 100, if mode == "burst" { 4. } else { 1. });
                        jobs.push((format!("{}{n} {:>4}% {name}", if nested { "nested" } else { "plain" }, loss * 100.), Box::new(move || Box::pin(solo(k, n, nested, l, s, 10)))))
                    }
                },
                "share" => for (on, other) in [("cubic", None), ("bbr now", Some(Policy::All))] {
                    for q in [25, 100, 400] { for loss in [0., 0.03] {
                        let l = p(loss, q, 1.);
                        jobs.push((format!("beside {on}, queue {q} ms, loss {}% | {name}", loss * 100.), Box::new(move || Box::pin(share(k, other, l, s, 30)))))
                    } }
                },
                "stalls" => for loss in [0.01, 0.03, 0.05, 0.08] {
                    let l = p(loss, 100, 1.);
                    jobs.push((format!("{:>2}% {name}", loss * 100.), Box::new(move || Box::pin(stalls(k, l, s, 180)))))
                },
                _ => panic!("mode"),
            }
        }
    }
    let (jobs, next, done) = (Arc::new(jobs), AtomicU64::new(0), Mutex::new(std::collections::BTreeMap::<String, Vec<Result<Out, String>>>::new()));
    std::thread::scope(|t| for _ in 0..threads { t.spawn(|| loop {
        let Some((name, job)) = jobs.get(next.fetch_add(1, Relaxed) as usize) else { break };
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().start_paused(true).build().unwrap();
        let r = rt.block_on(job()).map_err(|e| e.to_string());
        rt.shutdown_background();
        done.lock().unwrap().entry(name.clone()).or_default().push(r);
    }); });
    for (name, rs) in done.into_inner().unwrap() {
        let ok: Vec<Out> = rs.iter().filter_map(|r| r.as_ref().ok().copied()).collect();
        let m = |f: fn(&Out) -> f64| { let mut x: Vec<f64> = ok.iter().map(f).collect(); x.sort_by(f64::total_cmp); if x.is_empty() { (f64::NAN, f64::NAN, f64::NAN) } else { (x[x.len() / 2], x[0], x[x.len() - 1]) } };
        let (v, lo, hi) = m(|o| o.mbps);
        if mode == "stalls" {
            println!("{name:<16} {v:5.2} Mbit/s | packet size dropped in {:2} of {} runs | worst stall, middle run {:5.1} s, longest {:5.1} s | closed {}", ok.iter().filter(|o| o.holes > 0).count(), ok.len(), m(|o| o.rtt).0 / 1e3, m(|o| o.rtt).2 / 1e3, ok.iter().filter(|o| o.other > 0.).count());
            continue;
        }
        println!("{name:<44}|{v:6.2} ({lo:.2}-{hi:.2})|rtt {:4.0} p95 {:4.0}|other {:5.2}|holes {} of {}|least mtu {}|err {}", m(|o| o.rtt).0, m(|o| o.rtt95).0, m(|o| o.other).0, ok.iter().filter(|o| o.holes > 0).count(), ok.len(), ok.iter().map(|o| o.mtu).min().unwrap_or(0), rs.len() - ok.len());
    }
}
