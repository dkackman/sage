use anyhow::Result;
use sage_api::{
    AddKey, Amount, ChangePassword, DeleteWallet, GetKey, GetSecretKey, GetSyncStatus, Password,
    SendXch,
};

use super::TestApp;

fn password(value: &str) -> Password {
    Password::new(value)
}

fn send_to_self(address: String, auto_submit: bool, password: Option<Password>) -> SendXch {
    SendXch {
        confirmed_handles: Vec::new(),
        address,
        amount: Amount::u64(100),
        fee: Amount::u64(0),
        memos: vec![],
        clawback: None,
        auto_submit,
        coin_ids: None,
        fee_per_cost: None,
        deduct_fee: false,
        password,
    }
}

fn assert_password_error(result: Result<impl std::fmt::Debug>) {
    let error = result.expect_err("the password should be refused");
    assert!(error.to_string().contains("401"), "{error}");
}

async fn set_password(app: &TestApp, fingerprint: u32, old: &str, new: &str) -> Result<()> {
    app.change_password(ChangePassword {
        fingerprint,
        old_password: password(old),
        new_password: password(new),
    })
    .await?;
    Ok(())
}

async fn has_password(app: &TestApp, fingerprint: u32) -> Result<bool> {
    Ok(app
        .get_key(GetKey { fingerprint })
        .await?
        .key
        .expect("key is missing")
        .has_password)
}

#[tokio::test]
async fn a_password_is_needed_to_sign() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(1000).await?;
    let address = app.get_sync_status(GetSyncStatus {}).await?.receive_address;

    assert!(!has_password(&app, fingerprint).await?);
    set_password(&app, fingerprint, "", "hunter2").await?;
    assert!(has_password(&app, fingerprint).await?);

    // Building a transaction to review doesn't sign it.
    app.send_xch(send_to_self(address.clone(), false, None))
        .await?;

    assert_password_error(
        app.send_xch(send_to_self(address.clone(), true, None))
            .await,
    );
    assert_password_error(
        app.send_xch(send_to_self(address.clone(), true, Some(password("wrong"))))
            .await,
    );

    app.send_xch(send_to_self(address, true, Some(password("hunter2"))))
        .await?;

    Ok(())
}

#[tokio::test]
async fn a_password_is_needed_to_reveal_secrets() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(0).await?;
    set_password(&app, fingerprint, "", "hunter2").await?;

    assert_password_error(
        app.get_secret_key(GetSecretKey {
            fingerprint,
            password: None,
        })
        .await,
    );

    let secrets = app
        .get_secret_key(GetSecretKey {
            fingerprint,
            password: Some(password("hunter2")),
        })
        .await?
        .secrets
        .expect("secrets are missing");
    assert!(secrets.mnemonic.is_some());

    Ok(())
}

#[tokio::test]
async fn a_password_can_be_changed_and_removed() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(0).await?;
    set_password(&app, fingerprint, "", "first").await?;

    // The old password has to be right, and a failed change keeps it.
    assert_password_error(set_password(&app, fingerprint, "wrong", "second").await);
    set_password(&app, fingerprint, "first", "second").await?;

    assert_password_error(
        app.get_secret_key(GetSecretKey {
            fingerprint,
            password: Some(password("first")),
        })
        .await,
    );

    set_password(&app, fingerprint, "second", "").await?;
    assert!(!has_password(&app, fingerprint).await?);
    app.get_secret_key(GetSecretKey {
        fingerprint,
        password: None,
    })
    .await?;

    Ok(())
}

#[tokio::test]
async fn a_protected_key_can_only_be_deleted_with_its_password() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(0).await?;
    set_password(&app, fingerprint, "", "hunter2").await?;

    assert_password_error(
        app.delete_wallet(DeleteWallet {
            fingerprint,
            delete_keys: true,
            password: None,
        })
        .await,
    );
    assert!(app.get_key(GetKey { fingerprint }).await?.key.is_some());

    app.delete_wallet(DeleteWallet {
        fingerprint,
        delete_keys: true,
        password: Some(password("hunter2")),
    })
    .await?;
    assert!(app.get_key(GetKey { fingerprint }).await?.key.is_none());

    Ok(())
}

#[tokio::test]
async fn adding_a_protected_key_again_keeps_its_password() -> Result<()> {
    let mut app = TestApp::new().await?;
    let fingerprint = app.setup_bls(0).await?;
    set_password(&app, fingerprint, "", "hunter2").await?;

    let mnemonic = app
        .get_secret_key(GetSecretKey {
            fingerprint,
            password: Some(password("hunter2")),
        })
        .await?
        .secrets
        .and_then(|secrets| secrets.mnemonic)
        .expect("mnemonic is missing");

    let error = app
        .add_key(AddKey { key: mnemonic })
        .await
        .expect_err("the key already exists");
    assert!(
        error.to_string().contains("is already in the keychain"),
        "{error}"
    );
    assert!(has_password(&app, fingerprint).await?);

    Ok(())
}
