//! Regression test: removing a repo while its poll waits on the token store
//! must not deadlock the poller or wedge the store lock.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use repoman_core::model::SourceKind;
use repoman_core::poller::{PollOutcome, poll_repo};
use repoman_core::secrets::{SecretsError, Token, TokenStore};
use repoman_core::service::Service;
use repoman_core::store::{NewSource, Store};

/// A token store whose `get` blocks until the test releases it.
struct Gate {
    entered: Mutex<mpsc::Sender<()>>,
    release: Mutex<mpsc::Receiver<()>>,
}

impl TokenStore for Gate {
    fn set(&self, _: &str, _: &Token) -> Result<(), SecretsError> {
        Ok(())
    }
    fn get(&self, _: &str) -> Result<Option<Token>, SecretsError> {
        self.entered.lock().unwrap().send(()).unwrap();
        self.release.lock().unwrap().recv().unwrap();
        Ok(Some(Token::new("t")))
    }
    fn delete(&self, _: &str) -> Result<(), SecretsError> {
        Ok(())
    }
}

/// A wedged task would block runtime shutdown forever, so a failure exits
/// the process instead of panicking.
fn fail(msg: String) -> ! {
    eprintln!("{msg}");
    std::process::exit(101);
}

#[tokio::test(flavor = "multi_thread")]
async fn repo_removed_during_token_read_does_not_deadlock() {
    let store = Store::open_in_memory().unwrap();
    let src = store
        .insert_source(
            &NewSource {
                name: "gh".into(),
                kind: SourceKind::GitHub,
                api_url: "https://api.github.com/".parse().unwrap(),
            },
            "me",
        )
        .unwrap();
    let repo = store.insert_repo(src.id, "a", "b", "main").unwrap();
    let (etx, erx) = mpsc::channel();
    let (rtx, rrx) = mpsc::channel();
    let gate = Gate {
        entered: Mutex::new(etx),
        release: Mutex::new(rrx),
    };
    let (svc, _rx) = Service::new(store, Arc::new(gate));
    let (s2, id) = (Arc::clone(&svc), repo.id);
    let h = tokio::spawn(async move { poll_repo(&s2, id).await });
    tokio::task::spawn_blocking(move || erx.recv().unwrap())
        .await
        .unwrap();
    svc.store().delete_repo(id).unwrap();
    rtx.send(()).unwrap();

    match tokio::time::timeout(Duration::from_secs(5), h).await {
        Ok(Ok(Ok(PollOutcome::Gone))) => {}
        other => fail(format!("poll did not return Gone: {other:?}")),
    }
    let s3 = Arc::clone(&svc);
    let probe = tokio::time::timeout(
        Duration::from_secs(3),
        tokio::task::spawn_blocking(move || s3.store().sources().map(|v| v.len())),
    )
    .await;
    match probe {
        Ok(Ok(Ok(1))) => {}
        other => fail(format!("store is wedged after the poll: {other:?}")),
    }
}
