//! Test probe for the e2e suite: launches Chrome, prints "PID <chrome pid>", then waits forever.
//! Used to verify that Ctrl-C / SIGTERM leaves no Chrome behind.

use gc_driver::{Driver, DriverConfig};

#[tokio::main]
async fn main() {
    let d = Driver::new(DriverConfig {
        headless: true,
        ..DriverConfig::default()
    })
    .await
    .expect("launch");
    println!("PID {}", d.browser().pid());
    use std::io::Write;
    std::io::stdout().flush().ok();
    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
}
