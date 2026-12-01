use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use api_client::{auth::OperationProfile, dto::ReceiptDetail};

use super::*;

#[cfg(windows)]
#[expect(
    dead_code,
    reason = "the shared live login is used without business mutations"
)]
mod fixture {
    include!("../../tests/support/live.rs");
}

#[test]
fn print_refuses_to_use_a_preview_without_the_current_verified_session() {
    let client = SessionClient::new("https://print.invalid", OperationProfile::Web5).unwrap();
    let scope = Scope::from_verified_context(
        "https://print.invalid",
        "11111111-2222-4333-8444-555555555555",
        1,
    )
    .unwrap();
    let preview = PrintDocument::receipt(&receipt_fixture());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let result = runtime.block_on(print_to(
        &client,
        1,
        &scope,
        preview,
        "Microsoft Print to PDF".into(),
        None,
    ));
    assert_eq!(result, Err(PrintFailure::SessionChanged));
}

fn receipt_fixture() -> ReceiptDetail {
    api_client::dto::decode_success(include_str!(
        "../../../../contracts/fixtures/web3-v1/receipt-get-posted-response.json"
    ))
    .unwrap()
}

#[cfg(windows)]
#[test]
#[ignore = "requires the isolated loopback Host and opt-in Microsoft Print to PDF"]
fn live_prints_only_authorized_receipt_and_sale_and_produces_multipage_sample() {
    assert_eq!(
        std::env::var("RD_LIVE_ALLOW_PRINT").as_deref(),
        Ok("isolated-microsoft-pdf-only")
    );
    let runtime = tokio::runtime::Runtime::new().unwrap();
    runtime.block_on(async {
        let printer = "Microsoft Print to PDF";
        let available = printers().await.unwrap();
        assert!(
            available
                .iter()
                .any(|item| item.name == printer && item.available)
        );
        let (client, scope, generation) = fixture::login(false).await;
        let input =
            PrintDocument::receipt(&receipt::get(&client, generation, &scope, 1).await.unwrap());
        let sold = PrintDocument::sales(&sales::get(&client, generation, &scope, 1).await.unwrap());
        assert_ne!(input.identity.kind, sold.identity.kind);
        assert_eq!(input.identity.id, sold.identity.id);

        let directory =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/roadmap/rd07-print");
        std::fs::create_dir_all(&directory).unwrap();
        let previous = temporary_name(&directory, "unauthorized");
        let (denied, denied_scope, denied_generation) = fixture::login(true).await;
        assert_eq!(
            print_to(
                &denied,
                denied_generation,
                &denied_scope,
                sold.clone(),
                printer.into(),
                Some(previous.clone())
            )
            .await,
            Err(PrintFailure::Forbidden)
        );
        assert!(!previous.exists());
        let stale_path = temporary_name(&directory, "stale");
        let mut stale = input.clone();
        stale.identity.version = "AAAAAAAAAAA=".into();
        assert_eq!(
            print_to(
                &client,
                generation,
                &scope,
                stale,
                printer.into(),
                Some(stale_path.clone())
            )
            .await,
            Err(PrintFailure::ChangedDocument)
        );
        assert!(!stale_path.exists());
        let offline = temporary_name(&directory, "offline");
        assert_eq!(
            print_to(
                &client,
                generation,
                &scope,
                input.clone(),
                "RD-07 missing printer".into(),
                Some(offline.clone())
            )
            .await,
            Err(PrintFailure::Unavailable)
        );
        assert!(!offline.exists());

        for (name, preview) in [
            ("receipt", input),
            ("sales", sold.clone()),
            ("sales-reprint", sold),
        ] {
            let path = temporary_name(&directory, name);
            print_to(
                &client,
                generation,
                &scope,
                preview.clone(),
                printer.into(),
                Some(path.clone()),
            )
            .await
            .unwrap();
            assert_pdf(&path);
            eprintln!(
                "Native authorized {name} PDF ({} page/s): {}",
                preview.pages.len(),
                path.display()
            );
        }

        // A larger document derived from the pinned Receipt fixture tests
        // the same native painter without creating dozens of products.
        let mut body = serde_json::to_value(receipt_fixture()).unwrap();
        let base = body["lines"][0].clone();
        let lines: Vec<_> = (1..=85)
            .map(|index| {
                let mut line = base.clone();
                line["receiptLineId"] = serde_json::json!(index.to_string());
                line["lineNumber"] = serde_json::json!(index);
                line["productId"] = serde_json::json!(index);
                line["productDisplayName"] = serde_json::json!(format!(
                    "Cà phê rang nguyên hạt Điện Biên và Đắk Lắk · lô {index}"
                ));
                line
            })
            .collect();
        body["lines"] = serde_json::json!(lines);
        body["note"] = serde_json::json!("Mẫu thử phân trang tiếng Việt".repeat(21));
        let sample = PrintDocument::receipt(&serde_json::from_value(body).unwrap());
        assert!(sample.pages.len() > 2);
        let path = temporary_name(&directory, "multipage");
        native::submit(&sample, printer, Some(&path), || true).unwrap();
        assert_pdf(&path);
        eprintln!(
            "Native fixture PDF ({} pages): {}",
            sample.pages.len(),
            path.display()
        );
    });
}

#[cfg(windows)]
fn temporary_name(path: &Path, prefix: &str) -> PathBuf {
    path.join(format!("{prefix}-{}.pdf", std::process::id()))
}

#[cfg(windows)]
fn assert_pdf(path: &Path) {
    let deadline = Instant::now() + Duration::from_secs(12);
    loop {
        if let Ok(bytes) = std::fs::read(path)
            && bytes.starts_with(b"%PDF-")
            && bytes.windows(5).rev().take(32).any(|part| part == b"%%EOF")
        {
            return;
        }
        assert!(Instant::now() < deadline, "PDF spool file was not complete");
        std::thread::sleep(Duration::from_millis(100));
    }
}
