//! Two-mode bridge of the secret vault into Node.js.
//!
//! The native `DevFileVault` and `InMemoryVault` live in
//! `plangent-platform::secrets` and need no JavaScript callbacks. The Electron
//! `SafeStorageVault` (or any other adapter vault) is exposed through JS
//! callbacks in two modes:
//!
//! - [`SyncJsVault`] calls the callbacks on the current JS thread. It is used by
//!   the synchronous `setPassword` and `storageStatus` methods, where waiting
//!   for the event loop would deadlock the main thread of Node.js.
//! - [`AsyncJsVault`] calls the callbacks through a `ThreadsafeFunction` and
//!   waits for the answer on the Tokio worker, keeping the JS thread free. It
//!   serves the asynchronous `authenticatedRequest` and `checkConnection`.
//!
//! Both modes share the `plangent-v1` ciphertext format of
//! `server/infrastructure/secrets/index.ts`; the ciphertext bytes produced by
//! the JS vault are stored and read unchanged.

use std::sync::Arc;

use napi::bindgen_prelude::{Buffer, Function, FunctionRef};
use napi::threadsafe_function::{ThreadsafeFunction, ThreadsafeFunctionCallMode};
use napi::{Env, Status};
use plangent_platform::secrets::{
    DevFileVault, InMemoryVault, SecretResult, SecretVault, SecretVaultError, VaultKind,
};

/// Callbacks of an external JS vault (Electron `SafeStorageVault`).
///
/// The field names cross the boundary as `isAvailable`, `encrypt` and
/// `decrypt`, exactly like `NativeExternalVaultCallbacks` in the adapter.
#[napi(object)]
pub struct NativeExternalVaultCallbacks {
    /// Actual kind tag of the external vault: `safe-storage`, `dev-file` or
    /// `in-memory`.
    pub kind: String,
    /// Whether the vault can encrypt and decrypt right now.
    pub is_available: Function<'static, (), bool>,
    /// Encrypts a UTF-8 secret into a `plangent-v1` blob.
    pub encrypt: Function<'static, (String,), Buffer>,
    /// Decrypts a `plangent-v1` blob into a UTF-8 secret.
    pub decrypt: Function<'static, (Buffer,), String>,
}

/// Vault configuration accepted by `configureVault`.
///
/// It is the flat form of the adapter's discriminated union: `dev-file` uses
/// `dataDir`, `in-memory` accepts an optional 32-byte `key`, and `external`
/// requires `callbacks`.
#[napi(object)]
pub struct NativeVaultConfig {
    /// `dev-file`, `in-memory` or `external`.
    pub kind: String,
    /// Data directory of the native `dev-file` vault.
    pub data_dir: Option<String>,
    /// 32-byte key shared with the JS `InMemoryVault` instance.
    pub key: Option<Buffer>,
    /// Callbacks of the external JS vault.
    pub callbacks: Option<NativeExternalVaultCallbacks>,
}

/// Builds the configured vault. The boolean result marks an external vault,
/// whose synchronous paths require explicit callbacks per call.
pub fn build_vault(config: NativeVaultConfig) -> Result<(Arc<dyn SecretVault>, bool), String> {
    match config.kind.as_str() {
        "dev-file" => {
            let data_dir = config
                .data_dir
                .ok_or_else(|| "The dev-file secret vault requires dataDir".to_owned())?;
            Ok((Arc::new(DevFileVault::new(data_dir)), false))
        }
        "in-memory" => {
            let vault = match config.key {
                Some(key) => {
                    let key: [u8; 32] = key.as_ref().try_into().map_err(|_| {
                        "The in-memory secret vault key must be exactly 32 bytes".to_owned()
                    })?;
                    InMemoryVault::from_key(key)
                }
                None => InMemoryVault::new(),
            };
            Ok((Arc::new(vault), false))
        }
        "external" => {
            let callbacks = config
                .callbacks
                .ok_or_else(|| "The external secret vault requires callbacks".to_owned())?;
            let kind = vault_kind(&callbacks.kind)?;
            Ok((Arc::new(AsyncJsVault::new(kind, &callbacks)?), true))
        }
        other => Err(format!("Unknown secret vault kind: {other}")),
    }
}

fn vault_kind(kind: &str) -> Result<VaultKind, String> {
    match kind {
        "safe-storage" => Ok(VaultKind::SafeStorage),
        "dev-file" => Ok(VaultKind::DevFile),
        "in-memory" => Ok(VaultKind::InMemory),
        other => Err(format!("Unknown secret vault kind: {other}")),
    }
}

/// External vault for the asynchronous calls, backed by threadsafe functions.
///
/// Each call queues the JS callback and waits for its result on the current
/// Tokio worker; the JS thread stays free to run the callback. The calling
/// thread must belong to the multi-thread Tokio runtime of the addon.
pub struct AsyncJsVault {
    kind: VaultKind,
    // The weak (unref'd) mode keeps an idle vault from holding the Node.js
    // event loop open; a queued call still runs the callback.
    is_available: Arc<ThreadsafeFunction<(), bool, (), Status, false, true>>,
    encrypt: Arc<ThreadsafeFunction<String, Buffer, String, Status, false, true>>,
    decrypt: Arc<ThreadsafeFunction<Buffer, String, Buffer, Status, false, true>>,
}

impl AsyncJsVault {
    fn new(kind: VaultKind, callbacks: &NativeExternalVaultCallbacks) -> Result<Self, String> {
        let is_available = callbacks
            .is_available
            .build_threadsafe_function()
            .weak::<true>()
            .build_callback(|context| {
                let _: () = context.value;
                Ok(())
            })
            .map_err(|error| error.to_string())?;
        let encrypt = callbacks
            .encrypt
            .build_threadsafe_function()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        let decrypt = callbacks
            .decrypt
            .build_threadsafe_function()
            .weak::<true>()
            .build_callback(|context| Ok(context.value))
            .map_err(|error| error.to_string())?;
        Ok(Self {
            kind,
            is_available: Arc::new(is_available),
            encrypt: Arc::new(encrypt),
            decrypt: Arc::new(decrypt),
        })
    }
}

impl SecretVault for AsyncJsVault {
    fn kind(&self) -> VaultKind {
        self.kind
    }

    fn is_available(&self) -> bool {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let status = self.is_available.call_with_return_value(
            (),
            ThreadsafeFunctionCallMode::NonBlocking,
            move |result, _env| {
                let _ = sender.send(result);
                Ok(())
            },
        );
        if status != Status::Ok {
            return false;
        }
        tokio::task::block_in_place(|| receiver.blocking_recv())
            .ok()
            .and_then(Result::ok)
            .unwrap_or(false)
    }

    fn encrypt(&self, plain: &str) -> SecretResult<Vec<u8>> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let status = self.encrypt.call_with_return_value(
            plain.to_owned(),
            ThreadsafeFunctionCallMode::NonBlocking,
            move |result, _env| {
                let _ = sender.send(result);
                Ok(())
            },
        );
        if status != Status::Ok {
            return Err(SecretVaultError);
        }
        let buffer = tokio::task::block_in_place(|| receiver.blocking_recv())
            .map_err(|_| SecretVaultError)?
            .map_err(|_| SecretVaultError)?;
        Ok(buffer.as_ref().to_vec())
    }

    fn decrypt(&self, blob: &[u8]) -> SecretResult<String> {
        let (sender, receiver) = tokio::sync::oneshot::channel();
        let status = self.decrypt.call_with_return_value(
            Buffer::from(blob.to_vec()),
            ThreadsafeFunctionCallMode::NonBlocking,
            move |result, _env| {
                let _ = sender.send(result);
                Ok(())
            },
        );
        if status != Status::Ok {
            return Err(SecretVaultError);
        }
        tokio::task::block_in_place(|| receiver.blocking_recv())
            .map_err(|_| SecretVaultError)?
            .map_err(|_| SecretVaultError)
    }
}

/// External vault for synchronous N-API calls (`setPassword`,
/// `storageStatus`).
///
/// The callbacks run on the JS thread inside the calling native method, so no
/// event-loop turn is needed: a `ThreadsafeFunction` here would deadlock the
/// main thread of Node.js. The stored `napi_ref`s keep the functions alive and
/// are released when the call returns.
pub struct SyncJsVault {
    kind: VaultKind,
    env: usize,
    is_available: FunctionRef<(), bool>,
    encrypt: FunctionRef<(String,), Buffer>,
    decrypt: FunctionRef<(Buffer,), String>,
}

impl SyncJsVault {
    /// Creates the vault from the callbacks passed to a synchronous method.
    pub fn new(callbacks: NativeExternalVaultCallbacks, env: Env) -> Result<Self, String> {
        let kind = vault_kind(&callbacks.kind)?;
        Ok(Self {
            kind,
            env: env.raw() as usize,
            is_available: callbacks
                .is_available
                .create_ref()
                .map_err(|error| error.to_string())?,
            encrypt: callbacks
                .encrypt
                .create_ref()
                .map_err(|error| error.to_string())?,
            decrypt: callbacks
                .decrypt
                .create_ref()
                .map_err(|error| error.to_string())?,
        })
    }

    fn env(&self) -> Env {
        Env::from_raw(self.env as napi::sys::napi_env)
    }
}

impl SecretVault for SyncJsVault {
    fn kind(&self) -> VaultKind {
        self.kind
    }

    fn is_available(&self) -> bool {
        let env = self.env();
        self.is_available
            .borrow_back(&env)
            .ok()
            .and_then(|function| function.call(()).ok())
            .unwrap_or(false)
    }

    fn encrypt(&self, plain: &str) -> SecretResult<Vec<u8>> {
        let env = self.env();
        let function = self
            .encrypt
            .borrow_back(&env)
            .map_err(|_| SecretVaultError)?;
        let buffer = function
            .call((plain.to_owned(),))
            .map_err(|_| SecretVaultError)?;
        Ok(buffer.as_ref().to_vec())
    }

    fn decrypt(&self, blob: &[u8]) -> SecretResult<String> {
        let env = self.env();
        let function = self
            .decrypt
            .borrow_back(&env)
            .map_err(|_| SecretVaultError)?;
        function
            .call((Buffer::from(blob.to_vec()),))
            .map_err(|_| SecretVaultError)
    }
}
