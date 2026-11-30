use std::{
    cell::Cell,
    time::{SystemTime, UNIX_EPOCH},
};

use api_client::{
    auth::SessionClient,
    catalog::{
        CatalogMutationAck, Customer, CustomerMutation, CustomerSaveRequest,
        FrozenCustomerMutation, FrozenWarehouseMutation, Warehouse, WarehouseMutation,
        WarehouseSaveRequest, customers, warehouses,
    },
    transport::{ClientError, Delivery},
};
use client_core::{
    drafts::Scope,
    recovery::{Catalog, Fence, ReadbackKind},
};
use mydmsvn_desktop::recovery::{Attempt, DispatchResult, WriteGate};

#[path = "support/live.rs"]
mod live;

async fn warehouse_write(
    gate: &WriteGate,
    client: &SessionClient,
    scope: &Scope,
    generation: u64,
    mutation: WarehouseMutation,
) -> DispatchResult<CatalogMutationAck<Warehouse>> {
    let (write, prepared) = FrozenWarehouseMutation::new(scope.clone(), mutation).unwrap();
    gate.execute(prepared, async |permit| {
        write.dispatch(permit, client, generation).await.into()
    })
    .await
}

async fn customer_write(
    gate: &WriteGate,
    client: &SessionClient,
    scope: &Scope,
    generation: u64,
    mutation: CustomerMutation,
) -> DispatchResult<CatalogMutationAck<Customer>> {
    let (write, prepared) = FrozenCustomerMutation::new(scope.clone(), mutation).unwrap();
    gate.execute(prepared, async |permit| {
        write.dispatch(permit, client, generation).await.into()
    })
    .await
}

#[test]
#[ignore = "requires the isolated loopback RD live Host/SQL fixture"]
fn live_catalog_crud_and_ambiguous_customer_readback_keep_entity_scope() {
    live::require_isolated_mutations();
    tokio::runtime::Runtime::new().unwrap().block_on(async {
        let (client, scope, generation) = live::login(false).await;
        let warehouse_permission = warehouses::permissions(&client, generation, &scope).await.unwrap();
        let customer_permission = customers::permissions(&client, generation, &scope).await.unwrap();
        assert!(warehouse_permission.read && warehouse_permission.write);
        assert!(customer_permission.read && customer_permission.write);

        let temporary = tempfile::tempdir().unwrap();
        let path = temporary.path().join("pending.sqlite3");
        let gate = WriteGate::new(path.clone());
        let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
        let warehouse_code = format!("RD4-{now}-W");
        let customer_code = format!("RD4-{now}-C");
        let DispatchResult::Acknowledged(CatalogMutationAck::Saved(created_warehouse)) = warehouse_write(
            &gate, &client, &scope, generation, WarehouseMutation::Create(WarehouseSaveRequest {
                code: warehouse_code.clone(), name: "Kho thử nghiệm RD04".into(), address: None,
            })
        ).await else { panic!("Warehouse create must acknowledge"); };
        let warehouse_id = created_warehouse.id.get();
        let DispatchResult::Acknowledged(CatalogMutationAck::Saved(updated_warehouse)) = warehouse_write(
            &gate, &client, &scope, generation, WarehouseMutation::Update {
                id: warehouse_id, body: WarehouseSaveRequest {
                    code: warehouse_code.clone(),
                    name: "Kho đã cập nhật".into(),
                    address: Some("Địa chỉ kho kiểm thử".into()),
                },
            }
        ).await else { panic!("Warehouse update must acknowledge"); };
        assert_eq!(updated_warehouse.address.as_deref(), Some("Địa chỉ kho kiểm thử"));
        assert_eq!(warehouses::lookup(&client,generation,&scope,Some(&warehouse_code),10).await.unwrap()[0].id.get(), warehouse_id);

        let DispatchResult::Acknowledged(CatalogMutationAck::Saved(created_customer)) = customer_write(
            &gate, &client, &scope, generation, CustomerMutation::Create(CustomerSaveRequest {
                code: customer_code.clone(), name: "Khách thử nghiệm RD04".into(),
                address: None, phone: None, tax_code: None,
            })
        ).await else { panic!("Customer create must acknowledge"); };
        let customer_id = created_customer.id.get();
        let DispatchResult::Acknowledged(CatalogMutationAck::Saved(updated_customer)) = customer_write(
            &gate, &client, &scope, generation, CustomerMutation::Update {
                id: customer_id, body: CustomerSaveRequest {
                    code: customer_code.clone(), name: "Khách đã cập nhật".into(),
                    address: Some("Địa chỉ khách kiểm thử".into()), phone: Some("0123456789".into()),
                    tax_code: Some("RD04-TEST".into()),
                },
            }
        ).await else { panic!("Customer update must acknowledge"); };
        assert_eq!(updated_customer.phone.as_deref(), Some("0123456789"));
        assert_eq!(updated_customer.tax_code.as_deref(), Some("RD04-TEST"));
        assert_eq!(customers::lookup(&client,generation,&scope,Some(&customer_code),10).await.unwrap()[0].id.get(), customer_id);
        assert!(matches!(warehouse_write(
            &gate,&client,&scope,generation,WarehouseMutation::SetActive { id:warehouse_id, is_active:false }
        ).await, DispatchResult::Acknowledged(CatalogMutationAck::ActiveChanged)));
        assert!(matches!(customer_write(
            &gate,&client,&scope,generation,CustomerMutation::SetActive { id:customer_id, is_active:false }
        ).await, DispatchResult::Acknowledged(CatalogMutationAck::ActiveChanged)));
        assert!(!warehouses::get(&client, generation, &scope, warehouse_id).await.unwrap().is_active);
        assert!(!customers::get(&client, generation, &scope, customer_id).await.unwrap().is_active);

        // These entities intentionally use the same numeric key in the
        // disposable fixture, so a cross-resource readback would be visible.
        let same_id = std::env::var("RD_LIVE_CUSTOMER_ID").unwrap().parse::<i32>().unwrap();
        let warehouse_id_one = std::env::var("RD_LIVE_WAREHOUSE_ID").unwrap().parse::<i32>().unwrap();
        assert_eq!(warehouse_id_one, same_id);
        let warehouse_before = warehouses::get(&client,generation,&scope,same_id).await.unwrap();
        let customer_before = customers::get(&client,generation,&scope,same_id).await.unwrap();
        let updated_name = format!("Khách đối soát {now}");
        let (write, prepared) = FrozenCustomerMutation::new(
            scope.clone(),
            CustomerMutation::Update { id:same_id, body:CustomerSaveRequest {
                code:customer_before.code, name:updated_name.clone(), address:customer_before.address,
                phone:customer_before.phone, tax_code:customer_before.tax_code,
            }},
        ).unwrap();
        let op = prepared.record().operation_id();
        let calls = Cell::new(0);
        let uncertain = gate.execute(prepared, async |permit| {
            calls.set(calls.get() + 1);
            assert!(matches!(write.dispatch(permit,&client,generation).await.unwrap(), CatalogMutationAck::Saved(_)));
            Attempt::<()>::Uncertain(None)
        }).await;
        assert!(matches!(uncertain, DispatchResult::Uncertain { .. }));

        let reopened = WriteGate::new(path);
        let (second, current_scope, current) = live::login(false).await;
        let Fence::Owned(record) = reopened.inspect(Some(current_scope.clone())).await.unwrap() else {
            panic!("the Customer update is still unresolved");
        };
        assert_eq!(record.operation_id(), op);
        assert_eq!(record.target_id(), Some(i64::from(same_id)));
        assert_eq!(record.readback_kind(), Some(ReadbackKind::CatalogUpdate(Catalog::Customers)));
        let observed = customers::get(&second,current,&current_scope,same_id).await.unwrap();
        assert_eq!(observed.name, updated_name);
        let warehouse_after = warehouses::get(&second,current,&current_scope,same_id).await.unwrap();
        assert_eq!(warehouse_after.name, warehouse_before.name);
        let (_, possible_write) = FrozenWarehouseMutation::new(
            current_scope.clone(), WarehouseMutation::SetActive { id:warehouse_id, is_active:true },
        ).unwrap();
        assert!(matches!(reopened.execute(possible_write, async |_| {
            calls.set(calls.get() + 1);
            Attempt::Acknowledged(())
        }).await, DispatchResult::Fenced));
        assert_eq!(calls.get(), 1);

        let (denied, own, now) = live::login(true).await;
        for denial in [
            warehouses::get(&denied,now,&own,same_id).await.unwrap_err(),
            customers::get(&denied,now,&own,same_id).await.unwrap_err(),
        ] {
            assert_eq!(denial.delivery, Delivery::Response(403));
            assert_eq!(denial.error, ClientError::Forbidden);
        }
        eprintln!("Warehouse and Customer CRUD passed. Customer readback at reused numeric ID matches only Customer and remains fenced.");
    });
}
