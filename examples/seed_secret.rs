//! QA helper (not packaged): seed a Secret Service item so headless
//! scenarios can exercise the Bearer-gated provider chain.
//! Usage: seed_secret <key> <value>
use std::collections::HashMap;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let key = args.next().expect("usage: seed_secret <key> <value>");
    let value = args.next().expect("usage: seed_secret <key> <value>");
    let keyring = oo7::Keyring::new().await.expect("keyring");
    let attrs: HashMap<String, String> = HashMap::from([
        (
            "application".to_string(),
            "io.slackmem.SlackMem".to_string(),
        ),
        ("key".to_string(), key.clone()),
    ]);
    keyring
        .create_item(
            &format!("SlackMem {key}"),
            &attrs,
            oo7::Secret::text(&value),
            true, // replace
        )
        .await
        .expect("create_item");
    println!("SEEDED {key}");
}
