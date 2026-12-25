use crate::router::Router;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::time::{sleep, timeout};
use tracing::{debug, warn};

/// Probes a backend server address using a TCP connect probe with timeout.
pub async fn check_backend_tcp(address: &str, probe_timeout: Duration) -> bool {
    match timeout(probe_timeout, TcpStream::connect(address)).await {
        Ok(Ok(_stream)) => true,
        Ok(Err(e)) => {
            debug!(address, error = %e, "Backend TCP health check failed to connect");
            false
        }
        Err(_) => {
            debug!(address, "Backend TCP health check timed out");
            false
        }
    }
}

/// Runs a single health check pass across all registered backend servers.
pub async fn run_health_check_pass(router: &Router, probe_timeout: Duration) {
    let servers = router.all_servers();
    for srv in servers {
        let is_healthy = check_backend_tcp(&srv.address, probe_timeout).await;
        let prev = srv.is_healthy.swap(is_healthy, Ordering::Relaxed);

        if prev != is_healthy {
            if is_healthy {
                warn!(server = %srv.name, address = %srv.address, "Backend server transitioned to HEALTHY");
            } else {
                warn!(server = %srv.name, address = %srv.address, "Backend server transitioned to UNHEALTHY");
            }
        }

        // Export to Prometheus gauge
        metrics::gauge!("backend_health_status", "server" => srv.name.clone()).set(if is_healthy {
            1.0
        } else {
            0.0
        });
    }

    crate::command::record_memory_metrics();
}

/// Spawns an asynchronous background worker that regularly checks the health of all backend servers.
pub fn spawn_health_checker(
    router: Arc<Router>,
    interval: Duration,
    probe_timeout: Duration,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            run_health_check_pass(&router, probe_timeout).await;
            sleep(interval).await;
        }
    })
}
