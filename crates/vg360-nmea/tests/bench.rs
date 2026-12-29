//! The readers against simulated sensors: UDP, a TCP server that goes away and comes back, and a serial line on
//! a pseudo-terminal (the real termios path). And how reliably damaged sentences are thrown away, as an MCC.
use std::io::Write;
use std::net::{TcpListener, UdpSocket};
use std::sync::Arc;
use std::time::{Duration, Instant};
use vg360_nmea::nmea::{decode, encode, Line};
use vg360_nmea::sim::{damage, pashr, ports, sentences, truth, tss1, Rng};
use vg360_nmea::{readers, Hub, Key, LinkSpec, ShipCfg};

fn hub(link: serde_json::Value) -> (Arc<Hub>, readers::Readers) {
    let l: LinkSpec = serde_json::from_value(link).unwrap();
    l.check().unwrap();
    let h = Arc::new(Hub::new(ShipCfg::default(), std::slice::from_ref(&l)));
    let r = readers::start(&[l], h.clone());
    (h, r)
}
fn heading(h: &Hub) -> Option<f64> {
    h.view(Instant::now()).values[&Key::Heading].map(|s| s.v)
}
fn until(limit: Duration, mut ok: impl FnMut() -> bool) -> Duration {
    let t = Instant::now();
    while !ok() {
        assert!(t.elapsed() < limit, "not within {limit:?}");
        std::thread::sleep(Duration::from_millis(2));
    }
    t.elapsed()
}
fn free_udp() -> u16 {
    UdpSocket::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port()
}

#[test]
fn udp_arrives_ages_out_and_comes_back() {
    let port = free_udp();
    let (h, r) = hub(serde_json::json!({"name": "bridge", "source": "udp", "listen": format!("127.0.0.1:{port}")}));
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    let send = |b: &str| s.send_to(b.as_bytes(), ("127.0.0.1", port)).unwrap();
    until(Duration::from_secs(3), || {
        send(&encode("HEHDT,70.0,T"));
        heading(&h) == Some(70.0)
    });
    // two sentences in one datagram, the last without a line end
    send(&format!("{}{}", encode("HEHDT,71.0,T"), encode("WIMWV,40.0,R,23.1,N,A").trim_end()));
    let took = until(Duration::from_millis(200), || heading(&h) == Some(71.0));
    println!("UDP sentence to view: {took:?}");
    until(Duration::from_millis(200), || h.view(Instant::now()).values[&Key::RelWindSpeed].is_some());
    // silence: the heading reads NO DATA after its 1 s, the wind after its 3 s
    std::thread::sleep(Duration::from_millis(1100));
    let v = h.view(Instant::now());
    assert_eq!(v.values[&Key::Heading], None);
    assert!(v.values[&Key::RelWindSpeed].is_some());
    send(&encode("HEHDT,72.0,T"));
    until(Duration::from_millis(200), || heading(&h) == Some(72.0));
    r.stop();
}

#[test]
fn udp_from_an_unlisted_sender_is_ignored() {
    let port = free_udp();
    let (h, r) = hub(serde_json::json!({"name": "bridge", "source": "udp", "listen": format!("127.0.0.1:{port}"),
                                        "allow": ["192.0.2.1"]}));
    let s = UdpSocket::bind("127.0.0.1:0").unwrap();
    for _ in 0..20 {
        s.send_to(encode("HEHDT,70.0,T").as_bytes(), ("127.0.0.1", port)).unwrap();
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(h.links(Instant::now())[0].received, 0);
    r.stop();
}

/// An IBS network on a port of its own: IEC 61162-450 datagrams to a group, heard on the named port only.
#[cfg(target_os = "linux")]
#[test]
fn udp_group_on_a_named_network_port() {
    let port = free_udp();
    let (h, r) = hub(serde_json::json!({"name": "ibs", "source": "udp", "listen": format!("0.0.0.0:{port}"),
                                        "multicast": "239.192.0.4", "interface": "lo"}));
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::DGRAM, None).unwrap();
    s.set_multicast_if_v4(&std::net::Ipv4Addr::LOCALHOST).unwrap();
    let to = std::net::SocketAddr::from(([239, 192, 0, 4], port)).into();
    let d = format!("UdPbC\0\\s:II0001,n:1*00\\{}", pashr(0, 1_799_044_200_000));
    until(Duration::from_secs(3), || {
        s.send_to(d.as_bytes(), &to).unwrap();
        heading(&h).is_some()
    });
    let v = h.view(Instant::now()).values[&Key::Roll].unwrap().v;
    assert!((v - truth(0.0).roll).abs() < 0.006, "{v}");
    r.stop();
}

#[test]
fn a_missing_network_port_is_reported() {
    let (h, r) = hub(serde_json::json!({"name": "ibs", "source": "udp", "listen": "0.0.0.0:0", "interface": "nosuch0"}));
    until(Duration::from_secs(2), || h.links(Instant::now())[0].error.as_deref().is_some_and(|e| e.contains("nosuch0")));
    r.stop();
}

#[test]
fn tcp_reconnects() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let (h, r) = hub(serde_json::json!({"name": "mux", "source": "tcp", "host": format!("127.0.0.1:{port}")}));
    let (mut c, _) = l.accept().unwrap();
    // a sentence split over two writes
    c.write_all(b"$HEHDT,70.").unwrap();
    std::thread::sleep(Duration::from_millis(50));
    c.write_all(&encode("HEHDT,70.0,T").as_bytes()[10..]).unwrap();
    until(Duration::from_secs(1), || heading(&h) == Some(70.0));
    drop(c);
    until(Duration::from_secs(1), || h.links(Instant::now())[0].error.is_some());
    let (mut c, _) = l.accept().unwrap();
    c.write_all(encode("HEHDT,75.0,T").as_bytes()).unwrap();
    until(Duration::from_secs(1), || heading(&h) == Some(75.0));
    assert_eq!(h.links(Instant::now())[0].error, None);
    r.stop();
}

/// Six sensors on six gateway ports, two of them sending a heading: each value comes from the port named for it.
#[test]
fn a_gateway_with_one_sensor_to_a_port() {
    let servers: Vec<TcpListener> = (0..6).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let mut links: Vec<LinkSpec> = servers
        .iter()
        .zip(["gnss", "fog", "wind", "gyro", "log", "weather"])
        .map(|(s, n)| {
            serde_json::from_value(serde_json::json!({"name": n, "source": "tcp", "host": s.local_addr().unwrap().to_string()}))
                .unwrap()
        })
        .collect();
    links[1].take = vec![Key::Roll, Key::Pitch, Key::Heave, Key::Yaw];
    let cfg = ShipCfg { tss1: true, speed: vg360_nmea::SpeedRef::Water, ..Default::default() };
    vg360_nmea::check(&links, Some(&cfg), &[]).unwrap();
    let h = Arc::new(Hub::new(cfg, &links));
    let r = readers::start(&links, h.clone());
    let mut conns: Vec<_> = servers.iter().map(|s| s.accept().unwrap().0).collect();
    let mut send = |skip: usize| {
        for (i, (c, lines)) in conns.iter_mut().zip(ports(0, 1_799_044_200_000)).enumerate() {
            // the fibre-optic gyro reads 5 degrees more than the gyrocompass, to tell them apart
            for s in lines {
                let s = if s.contains("HETHS") { encode("HETHS,100.0,A") } else { s };
                if i != skip {
                    c.write_all(s.as_bytes()).unwrap();
                }
            }
        }
    };
    send(9);
    let t = truth(0.0);
    let get = |k: Key| h.view(Instant::now()).values[&k].map(|s| s.v);
    until(Duration::from_secs(1), || {
        [Key::Lat, Key::Roll, Key::Heading, Key::RelWindSpeed, Key::Stw, Key::Pressure].iter().all(|k| get(*k).is_some())
    });
    for (k, want, tol) in [
        (Key::Roll, t.roll, 0.006),
        (Key::Pitch, t.pitch, 0.006),
        (Key::Heave, t.heave, 0.006),
        (Key::Heading, t.heading, 0.06),
        (Key::Yaw, 100.0, 0.0),
        (Key::Stw, t.sog - 0.5, 0.06),
        (Key::Pressure, t.pressure, 0.06),
        (Key::AirTemp, t.air_temp, 0.06),
        (Key::RelWindSpeed, t.rel_wind_speed, 0.06),
    ] {
        assert!((get(k).unwrap() - want).abs() <= tol, "{k:?}: {:?}, not {want}", get(k));
    }
    assert!(h.links(Instant::now()).iter().all(|l| l.rejected == 0));
    // the gyrocompass falls silent: its heading goes, and the other gyro does not take its place
    let started = Instant::now();
    while started.elapsed() < Duration::from_millis(1300) {
        send(3);
        std::thread::sleep(Duration::from_millis(100));
    }
    assert_eq!((get(Key::Heading), get(Key::Yaw)), (None, Some(100.0)));
    r.stop();
}

/// TSS1 has no checksum: how much its fixed shape catches when one character is damaged. Safe is no reading, or the
/// true one (damage in the unused accelerations).
#[test]
fn damaged_tss1_mcc() {
    let (cfg, mut r) = (ShipCfg { tss1: true, ..Default::default() }, Rng(5));
    let (mut tp, mut tn, mut fp, mut fneg) = (0f64, 0f64, 0f64, 0f64);
    for i in 0..100_000u64 {
        let s = tss1(&truth((i % 5000) as f64 / 10.0));
        let good = decode(s.as_bytes(), &cfg);
        assert!(matches!(good, Ok(Line::Values(..))));
        if i % 2 == 0 {
            let got = decode(&damage(&s, 1, &mut r), &cfg);
            if matches!(got, Ok(Line::Values(..))) && got != good {
                fneg += 1.0;
            } else {
                tp += 1.0;
            }
        } else if good.is_ok() {
            tn += 1.0;
        } else {
            fp += 1.0;
        }
    }
    let mcc = (tp * tn - fp * fneg) / ((tp + fp) * (tp + fneg) * (tn + fp) * (tn + fneg)).sqrt();
    println!("TSS1: tp {tp} tn {tn} fp {fp} fn {fneg}: MCC {mcc:.4}");
    assert!(mcc > 0.95, "MCC {mcc}");
}

#[cfg(target_os = "linux")]
#[test]
fn serial_line() {
    use std::os::fd::FromRawFd;
    extern "C" {
        fn posix_openpt(flags: i32) -> i32;
        fn grantpt(fd: i32) -> i32;
        fn unlockpt(fd: i32) -> i32;
        fn ptsname_r(fd: i32, buf: *mut std::ffi::c_char, len: usize) -> i32;
    }
    let mut name = [0; 64];
    // SAFETY: plain libc calls on a descriptor this test opens and then owns through `master`
    let mut master = unsafe {
        let fd = posix_openpt(2 | 0o400); // O_RDWR | O_NOCTTY
        assert!(fd >= 0 && grantpt(fd) == 0 && unlockpt(fd) == 0 && ptsname_r(fd, name.as_mut_ptr(), 64) == 0);
        std::fs::File::from_raw_fd(fd)
    };
    let dev = unsafe { std::ffi::CStr::from_ptr(name.as_ptr()) }.to_str().unwrap().to_string();
    let (h, r) = hub(serde_json::json!({"name": "gyro", "source": "serial", "device": dev}));
    until(Duration::from_secs(3), || {
        master.write_all(encode("HEHDT,70.0,T").as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        heading(&h) == Some(70.0)
    });
    // an idle line is not an error
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!((heading(&h), h.links(Instant::now())[0].error.clone()), (None, None));
    master.write_all(encode("HEHDT,71.0,T").as_bytes()).unwrap();
    until(Duration::from_millis(700), || heading(&h) == Some(71.0));
    drop(master);
    until(Duration::from_secs(3), || h.links(Instant::now())[0].error.is_some());
    r.stop();
}

/// The simulated minute, with 3 % of the sentences damaged: what a frame shows is close to the truth at its time.
#[test]
fn a_simulated_minute_matches_the_truth() {
    let (h, mut r, t0) = (Hub::new(ShipCfg::default(), &[]), Rng(3), Instant::now());
    let mut worst = 0.0f64;
    let mut no_wind = 0;
    for tick in 0..600u64 {
        let at = t0 + Duration::from_millis(tick * 100);
        for s in sentences(tick, 1_799_044_200_000 + tick as i64 * 100, !(200..320).contains(&tick)) {
            let b = if r.chance(0.03) { damage(&s, 1, &mut r) } else { s.into_bytes() };
            h.ingest("sim", &b, at);
        }
        let v = h.view(at + Duration::from_millis(50));
        let shown = v.values[&Key::Roll].expect("roll is sent ten times a second").v;
        worst = worst.max((shown - truth(tick as f64 / 10.0 + 0.05).roll).abs());
        no_wind += usize::from(v.values[&Key::RelWindSpeed].is_none());
    }
    println!("largest roll error {worst:.2} deg; wind NO DATA on {no_wind} of 600 frames");
    assert!(worst < 1.6, "{worst}");
    // unplugged for 12 s; the last reading is shown for up to 3 s of them
    assert!((85..=100).contains(&no_wind), "{no_wind}");
}

/// Damaged sentences (1 to 4 characters changed) against good ones: "no reading taken from it" is the positive class.
#[test]
fn damaged_sentences_are_rejected_mcc() {
    let (cfg, mut r) = (ShipCfg::default(), Rng(11));
    let utc = |t: u64| 1_799_044_200_000 + t as i64 * 100;
    let mut pool: Vec<String> = (0..200).flat_map(|t| sentences(t, utc(t), true)).collect();
    pool.extend((0..200).map(|t| pashr(t, utc(t))));
    let (mut tp, mut tn, mut fp, mut fneg) = (0f64, 0f64, 0f64, 0f64);
    for i in 0..100_000 {
        let s = &pool[r.below(pool.len())];
        let bad = i % 2 == 0;
        let n = 1 + r.below(4);
        let line = if bad { damage(s, n, &mut r) } else { s.clone().into_bytes() };
        match (bad, !matches!(decode(&line, &cfg), Ok(Line::Values(..)))) {
            (true, true) => tp += 1.0,
            (true, false) => {
                assert!(n > 1, "one changed character always shows: {s:?} {:?}", String::from_utf8_lossy(&line));
                fneg += 1.0;
            }
            (false, true) => fp += 1.0,
            (false, false) => tn += 1.0,
        }
    }
    let mcc = (tp * tn - fp * fneg) / ((tp + fp) * (tp + fneg) * (tn + fp) * (tn + fneg)).sqrt();
    println!("tp {tp} tn {tn} fp {fp} fn {fneg}: MCC {mcc:.5}");
    assert!(fp == 0.0 && mcc > 0.995, "MCC {mcc}");
}
