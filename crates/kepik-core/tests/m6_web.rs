use kepik_core::tools::policy::PolicyDecision;
use kepik_core::tools::web::{
    is_public_address, DestinationError, DestinationPolicy, FetchError, FetchExecutor,
    NetworkCapability,
};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;
use tokio::net::TcpListener;

const PUBLIC_V4: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);

#[test]
fn address_classification_refuses_private_and_reserved_ranges() {
    let refused = [
        "0.0.0.0",
        "10.1.2.3",
        "100.64.0.1",
        "100.100.100.200",
        "100.127.255.254",
        "127.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "192.168.1.1",
        "192.0.0.1",
        "192.0.2.1",
        "198.18.0.1",
        "198.51.100.1",
        "203.0.113.1",
        "224.0.0.1",
        "255.255.255.255",
        "::",
        "::1",
        "fe80::1",
        "fc00::1",
        "fd00:ec2::254",
        "ff02::1",
        "2001:db8::1",
        "2001:0000::1",
        "2002:7f00:1::1",
        "64:ff9b::7f00:1",
        "100::1",
        "::ffff:127.0.0.1",
    ];
    for raw in refused {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(!is_public_address(ip), "must refuse {raw}");
    }

    for raw in [
        "1.1.1.1",
        "8.8.8.8",
        "93.184.216.34",
        "2606:4700:4700::1111",
    ] {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(is_public_address(ip), "must permit public {raw}");
    }
}

#[test]
fn policy_requires_http_or_https_and_rejects_credentials() {
    let policy = DestinationPolicy::default();
    assert!(matches!(
        policy.validate_url("file:///etc/passwd"),
        Err(DestinationError::SchemeNotAllowed(_))
    ));
    assert!(matches!(
        policy.validate_url("https://user:pass@example.com/"),
        Err(DestinationError::CredentialsInUrl)
    ));
    assert!(matches!(
        policy.validate_url("https://example.com:99999/"),
        Err(DestinationError::InvalidUrl)
    ));
}

#[test]
fn mixed_dns_answers_fail_closed_when_one_is_private() {
    let policy = DestinationPolicy::default();
    let addresses = [
        SocketAddr::new(PUBLIC_V4.into(), 80),
        SocketAddr::new(Ipv6Addr::LOCALHOST.into(), 80),
    ];
    assert!(matches!(
        policy.validate_resolved_addresses(addresses),
        Err(DestinationError::PrivateAddress)
    ));
}

#[tokio::test]
async fn policy_denial_refuses_before_url_or_network_work() {
    let executor = FetchExecutor::new(
        DestinationPolicy::default(),
        NetworkCapability::public_web(),
    );
    let decision = PolicyDecision::RequireApproval {
        family: "web:fetch".into(),
        description: "fetch a page".into(),
    };
    assert!(matches!(
        executor.fetch(&decision, "not even a URL").await,
        Err(FetchError::PolicyDenied(_))
    ));
}

#[tokio::test]
async fn empty_host_allowlist_disables_network_access() {
    let executor = FetchExecutor::new(
        DestinationPolicy::default(),
        NetworkCapability::for_hosts(Vec::<String>::new()),
    );
    assert!(matches!(
        executor
            .fetch(&PolicyDecision::Allow, "https://example.test")
            .await,
        Err(FetchError::CapabilityDisabled)
    ));
}

#[tokio::test]
async fn host_allowlist_refuses_unlisted_host_before_dns() {
    let executor = FetchExecutor::new(
        DestinationPolicy::default(),
        NetworkCapability::for_hosts(["allowed.test"]),
    );
    let result = executor
        .fetch(&PolicyDecision::Allow, "https://denied.test")
        .await;
    assert!(matches!(
        result,
        Err(FetchError::Destination(DestinationError::CapabilityDenied(host))) if host == "denied.test"
    ));
}

#[tokio::test]
async fn enabled_capability_refuses_loopback_before_any_connection() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let connections = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&connections);
    let accept_task = tokio::spawn(async move {
        if listener.accept().await.is_ok() {
            seen.fetch_add(1, Ordering::SeqCst);
        }
    });

    let executor = FetchExecutor::new(
        DestinationPolicy::default(),
        NetworkCapability::public_web(),
    );
    let result = executor
        .fetch(&PolicyDecision::Allow, &format!("http://{address}/"))
        .await;
    assert!(matches!(
        result,
        Err(FetchError::Destination(DestinationError::PrivateAddress))
    ));
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(connections.load(Ordering::SeqCst), 0);
    accept_task.abort();
}
