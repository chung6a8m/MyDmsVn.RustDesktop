use std::{
    cell::Cell,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

use api_client::{
    auth::{Action, OperationProfile, SessionClient},
    dto::ProductSaveRequest,
    products::{self, FrozenProductMutation, ProductMutation, ProductMutationAck},
    transport::{ClientError, Delivery},
};
use client_core::{
    drafts::Scope,
    recovery::{Catalog, Fence, ReadbackKind},
};
use mydmsvn_desktop::recovery::{Attempt, DispatchResult, WriteGate};

async fn login(denied: bool) -> (SessionClient, Scope, u64) {
    let origin = std::env::var("RD_LIVE_ORIGIN").expect("use the isolated fixture launcher");
    assert_eq!(
        url::Url::parse(&origin).unwrap().host_str(),
        Some("localhost")
    );
    let client = SessionClient::new(&origin, OperationProfile::Web5).unwrap();
    let prefix = if denied { "RD_LIVE_DENIED" } else { "RD_LIVE" };
    let view = client
        .start(Action::Login {
            username: std::env::var(format!("{prefix}_USERNAME")).unwrap(),
            password: std::env::var(format!("{prefix}_PASSWORD")).unwrap(),
        })
        .unwrap()
        .run()
        .await
        .unwrap();
    (client, view.scope.unwrap(), view.generation)
}

fn gate(directory: &Path) -> WriteGate {
    WriteGate::new(directory.join("pending.sqlite3"))
}

async fn dispatch(
    gate: &WriteGate,
    client: &SessionClient,
    scope: &Scope,
    generation: u64,
    mutation: ProductMutation,
) -> DispatchResult<ProductMutationAck> {
    let (request, intent) = FrozenProductMutation::new(scope.clone(), mutation).unwrap();
    gate.execute(intent, async |permit| {
        Attempt::from(request.dispatch(permit, client, generation).await)
    })
    .await
}

#[test]
#[ignore = "requires the isolated loopback RD live Host/SQL fixture"]
fn live_products_use_catalog_wire_and_keep_lost_write_fenced_after_readback() {
    assert_eq!(
        std::env::var("RD_LIVE_ALLOW_MUTATION").as_deref(),
        Ok("isolated-rust-desktop-only"),
    );

    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let (client, scope, generation) = login(false).await;
        let allowed = products::permissions(&client, generation, &scope).await.unwrap();
        assert!(allowed.read && allowed.write);
        let first_page = products::list(&client, generation, &scope, None, 1, 1, true)
            .await
            .unwrap();
        assert_eq!(first_page.page_number, 1);
        assert_eq!(first_page.page_size, 1);
        assert_eq!(first_page.items.len(), 1);

        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let normal_code = format!("RD3-{timestamp}-A");
        let first_gate = gate(directory.path());
        let initial = ProductSaveRequest {
            code: normal_code.clone(),
            name: "Mặt hàng kiểm thử".into(),
            unit: "cái".into(),
        };
        let DispatchResult::Acknowledged(ProductMutationAck::Saved(saved)) =
            dispatch(&first_gate, &client, &scope, generation, ProductMutation::Create(initial)).await
        else {
            panic!("the allowed Product create should acknowledge");
        };
        let id = saved.id.get();
        let updated = ProductSaveRequest {
            code: normal_code.clone(),
            name: "Mặt hàng đã chỉnh".into(),
            unit: "hộp".into(),
        };
        let DispatchResult::Acknowledged(ProductMutationAck::Saved(saved)) =
            dispatch(&first_gate, &client, &scope, generation, ProductMutation::Update { id, body: updated }).await
        else {
            panic!("the allowed Product update should acknowledge");
        };
        assert_eq!(saved.name, "Mặt hàng đã chỉnh");
        assert_eq!(saved.unit, "hộp");
        assert!(matches!(
            dispatch(
                &first_gate,
                &client,
                &scope,
                generation,
                ProductMutation::SetActive { id, is_active: false },
            ).await,
            DispatchResult::Acknowledged(ProductMutationAck::ActiveChanged)
        ));
        assert!(!products::get(&client, generation, &scope, id).await.unwrap().is_active);
        assert!(matches!(first_gate.inspect(Some(scope.clone())).await.unwrap(), Fence::Clear));

        let code = format!(" RD3-{timestamp}-B ");
        let (request, intent) = FrozenProductMutation::new(
            scope.clone(),
            ProductMutation::Create(ProductSaveRequest {
                code: code.clone(),
                name: "Mặt hàng mất ACK".into(),
                unit: "cái".into(),
            }),
        ).unwrap();
        let op = intent.record().operation_id();
        let calls = Cell::new(0);
        let dropped = first_gate.execute(intent, async |permit| {
            calls.set(calls.get() + 1);
            assert!(matches!(
                request.dispatch(permit, &client, generation).await.unwrap(),
                ProductMutationAck::Saved(_)
            ));
            Attempt::<()>::Uncertain(None)
        }).await;
        assert!(matches!(dropped, DispatchResult::Uncertain { .. }));

        let reopened = gate(directory.path());
        let (fresh, current_scope, current) = login(false).await;
        assert_eq!(scope, current_scope);
        let Fence::Owned(pending) = reopened.inspect(Some(current_scope.clone())).await.unwrap() else {
            panic!("client must retain an UNKNOWN record across reopening");
        };
        assert_eq!(pending.operation_id(), op);
        assert_eq!(pending.readback_kind(), Some(ReadbackKind::CatalogCreate(Catalog::Products)));
        assert_eq!(pending.readback_code(), Some(code.as_str()));

        let readback = products::list(&fresh, current, &current_scope, Some(code.trim()), 1, 50, true)
            .await
            .unwrap();
        let exact: Vec<_> = readback.items.iter().filter(|item| item.code == code).collect();
        assert_eq!(exact.len(), 1);
        assert_eq!(exact[0].name, "Mặt hàng mất ACK");
        assert!(matches!(reopened.inspect(Some(current_scope.clone())).await.unwrap(), Fence::Owned(_)));

        let (_, another) = FrozenProductMutation::new(
            current_scope.clone(),
            ProductMutation::SetActive { id, is_active: true },
        ).unwrap();
        assert!(matches!(
            reopened.execute(another, async |_| {
                calls.set(calls.get() + 1);
                Attempt::Acknowledged(())
            }).await,
            DispatchResult::Fenced
        ));
        assert_eq!(calls.get(), 1);

        let (denied, denied_scope, denied_generation) = login(true).await;
        let denied_permissions = products::permissions(&denied, denied_generation, &denied_scope).await.unwrap();
        assert!(!denied_permissions.read);
        assert!(!denied_permissions.write);
        let denied_result = products::get(&denied, denied_generation, &denied_scope, id).await.unwrap_err();
        assert_eq!(denied_result.error, ClientError::Forbidden);
        assert_eq!(denied_result.delivery, Delivery::Response(403));
        eprintln!("Verified Product CRUD; one matching lost-ACK Product readback, original fence retained.");
    });
}
