use std::{collections::HashMap, sync::Mutex};

use bip39::Mnemonic;
use chia_wallet_sdk::prelude::*;
use rand::SeedableRng;
use rand_chacha::ChaCha20Rng;

use crate::{
    KeychainError,
    encrypt::{decrypt, encrypt},
    key_data::{KeyData, SecretKeyData},
};

#[derive(Debug)]
pub struct Keychain {
    rng: ChaCha20Rng,
    keys: HashMap<u32, KeyData>,
    /// Whether each secret key needs a password, filled in as keys are checked.
    protected: Mutex<HashMap<u32, bool>>,
}

/// A key's secrets encrypted under a new password, to be saved before it's applied.
#[derive(Debug)]
pub struct PasswordChange {
    fingerprint: u32,
    key_data: KeyData,
    protected: bool,
}

impl Default for Keychain {
    fn default() -> Self {
        Self {
            rng: ChaCha20Rng::from_entropy(),
            keys: HashMap::default(),
            protected: Mutex::default(),
        }
    }
}

impl Keychain {
    pub fn from_bytes(data: &[u8]) -> Result<Self, KeychainError> {
        let keys = bincode::deserialize(data)?;
        Ok(Self {
            rng: ChaCha20Rng::from_entropy(),
            keys,
            protected: Mutex::default(),
        })
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>, KeychainError> {
        Ok(bincode::serialize(&self.keys)?)
    }

    /// Prepare a replacement keychain without removing the live key until persistence succeeds.
    pub fn to_bytes_without(&self, fingerprint: u32) -> Result<Vec<u8>, KeychainError> {
        let mut keys = self.keys.iter().collect::<HashMap<_, _>>();
        keys.remove(&fingerprint);
        Ok(bincode::serialize(&keys)?)
    }

    pub fn contains(&self, fingerprint: u32) -> bool {
        self.keys.contains_key(&fingerprint)
    }

    pub fn remove(&mut self, fingerprint: u32) -> bool {
        self.forget_protection(fingerprint);
        self.keys.remove(&fingerprint).is_some()
    }

    pub fn fingerprints(&self) -> impl Iterator<Item = u32> + '_ {
        self.keys.keys().copied()
    }

    pub fn extract_public_key(&self, fingerprint: u32) -> Result<Option<PublicKey>, KeychainError> {
        match self.keys.get(&fingerprint) {
            Some(KeyData::Public { master_pk } | KeyData::Secret { master_pk, .. }) => {
                Ok(Some(PublicKey::from_bytes(master_pk)?))
            }
            None => Ok(None),
        }
    }

    pub fn extract_secrets(
        &self,
        fingerprint: u32,
        password: &[u8],
    ) -> Result<(Option<Mnemonic>, Option<SecretKey>), KeychainError> {
        match self.keys.get(&fingerprint) {
            Some(KeyData::Public { .. }) | None => Ok((None, None)),
            Some(KeyData::Secret {
                entropy, encrypted, ..
            }) => {
                let data = decrypt::<SecretKeyData>(encrypted, password)?;

                let mnemonic = if *entropy {
                    Some(Mnemonic::from_entropy(&data.0)?)
                } else {
                    None
                };

                let secret_key = if let Some(mnemonic) = mnemonic.as_ref() {
                    SecretKey::from_seed(&mnemonic.to_seed(""))
                } else {
                    SecretKey::from_bytes(&data.0.try_into().expect("invalid length"))?
                };

                Ok((mnemonic, Some(secret_key)))
            }
        }
    }

    /// Whether the key's secrets need a password other than the empty one. Public keys don't.
    pub fn is_password_protected(&self, fingerprint: u32) -> bool {
        let Some(KeyData::Secret { encrypted, .. }) = self.keys.get(&fingerprint) else {
            return false;
        };

        let mut protected = self.protected.lock().expect("poisoned");

        *protected
            .entry(fingerprint)
            .or_insert_with(|| decrypt::<SecretKeyData>(encrypted, b"").is_err())
    }

    /// Encrypts the key's secrets under a new password. An empty password removes protection.
    /// The keychain doesn't change until the result is passed to [`Self::apply_password_change`].
    pub fn change_password(
        &mut self,
        fingerprint: u32,
        old_password: &[u8],
        new_password: &[u8],
    ) -> Result<PasswordChange, KeychainError> {
        let Some(KeyData::Secret {
            master_pk,
            entropy,
            encrypted,
        }) = self.keys.get(&fingerprint)
        else {
            return Err(KeychainError::NoSecretKey);
        };

        let data = decrypt::<SecretKeyData>(encrypted, old_password)?;
        let (master_pk, entropy) = (*master_pk, *entropy);
        let encrypted = encrypt(new_password, &mut self.rng, &data)?;

        Ok(PasswordChange {
            fingerprint,
            key_data: KeyData::Secret {
                master_pk,
                entropy,
                encrypted,
            },
            protected: !new_password.is_empty(),
        })
    }

    /// The keychain as it will be saved once the password change is applied.
    pub fn to_bytes_with(&self, change: &PasswordChange) -> Result<Vec<u8>, KeychainError> {
        let mut keys = self.keys.iter().collect::<HashMap<_, _>>();
        keys.insert(&change.fingerprint, &change.key_data);
        Ok(bincode::serialize(&keys)?)
    }

    pub fn apply_password_change(&mut self, change: PasswordChange) {
        self.protected
            .lock()
            .expect("poisoned")
            .insert(change.fingerprint, change.protected);
        self.keys.insert(change.fingerprint, change.key_data);
    }

    fn forget_protection(&self, fingerprint: u32) {
        self.protected
            .lock()
            .expect("poisoned")
            .remove(&fingerprint);
    }

    pub fn has_secret_key(&self, fingerprint: u32) -> bool {
        let Some(key_data) = self.keys.get(&fingerprint) else {
            return false;
        };

        match key_data {
            KeyData::Public { .. } => false,
            KeyData::Secret { .. } => true,
        }
    }

    pub fn add_public_key(&mut self, master_pk: &PublicKey) -> Result<u32, KeychainError> {
        let fingerprint = master_pk.get_fingerprint();

        if self.contains(fingerprint) {
            return Err(KeychainError::KeyExists);
        }

        self.keys.insert(
            fingerprint,
            KeyData::Public {
                master_pk: master_pk.to_bytes(),
            },
        );

        Ok(fingerprint)
    }

    pub fn add_secret_key(
        &mut self,
        master_sk: &SecretKey,
        password: &[u8],
    ) -> Result<u32, KeychainError> {
        let master_pk = master_sk.public_key();
        let fingerprint = master_pk.get_fingerprint();

        if self.contains(fingerprint) {
            return Err(KeychainError::KeyExists);
        }

        let encrypted = encrypt(
            password,
            &mut self.rng,
            &SecretKeyData(master_sk.to_bytes().to_vec()),
        )?;
        self.forget_protection(fingerprint);

        self.keys.insert(
            fingerprint,
            KeyData::Secret {
                master_pk: master_pk.to_bytes(),
                entropy: false,
                encrypted,
            },
        );

        Ok(fingerprint)
    }

    pub fn add_mnemonic(
        &mut self,
        mnemonic: &Mnemonic,
        password: &[u8],
    ) -> Result<u32, KeychainError> {
        let entropy = mnemonic.to_entropy();
        let seed = mnemonic.to_seed("");
        let master_sk = SecretKey::from_seed(&seed);
        let master_pk = master_sk.public_key();
        let fingerprint = master_pk.get_fingerprint();

        if self.contains(fingerprint) {
            return Err(KeychainError::KeyExists);
        }

        let encrypted = encrypt(password, &mut self.rng, &SecretKeyData(entropy))?;
        self.forget_protection(fingerprint);

        self.keys.insert(
            fingerprint,
            KeyData::Secret {
                master_pk: master_pk.to_bytes(),
                entropy: true,
                encrypted,
            },
        );

        Ok(fingerprint)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mnemonic() -> Mnemonic {
        Mnemonic::from_entropy(&[0u8; 16]).expect("valid entropy")
    }

    fn change(keychain: &mut Keychain, fingerprint: u32, old: &[u8], new: &[u8]) {
        let change = keychain
            .change_password(fingerprint, old, new)
            .expect("password change");
        keychain.apply_password_change(change);
    }

    #[test]
    fn test_change_password() {
        let mut keychain = Keychain::default();
        let fingerprint = keychain.add_mnemonic(&mnemonic(), b"").expect("add");
        assert!(!keychain.is_password_protected(fingerprint));

        change(&mut keychain, fingerprint, b"", b"secret123");
        assert!(keychain.is_password_protected(fingerprint));
        assert!(keychain.extract_secrets(fingerprint, b"").is_err());
        let (mnemonic_out, secret_key) = keychain
            .extract_secrets(fingerprint, b"secret123")
            .expect("decrypt");
        assert!(mnemonic_out.is_some() && secret_key.is_some());

        change(&mut keychain, fingerprint, b"secret123", b"");
        assert!(!keychain.is_password_protected(fingerprint));
        assert!(keychain.extract_secrets(fingerprint, b"").is_ok());
    }

    #[test]
    fn test_change_password_is_staged() {
        let mut keychain = Keychain::default();
        let fingerprint = keychain.add_mnemonic(&mnemonic(), b"").expect("add");

        let staged = keychain
            .change_password(fingerprint, b"", b"pass")
            .expect("password change");
        let bytes = keychain.to_bytes_with(&staged).expect("serialize");

        // Unapplied, the live keychain still uses the old password.
        assert!(keychain.extract_secrets(fingerprint, b"").is_ok());

        let saved = Keychain::from_bytes(&bytes).expect("deserialize");
        assert!(saved.is_password_protected(fingerprint));
        assert!(saved.extract_secrets(fingerprint, b"pass").is_ok());
    }

    #[test]
    fn test_change_password_wrong_old_password() {
        let mut keychain = Keychain::default();
        let fingerprint = keychain.add_mnemonic(&mnemonic(), b"correct").expect("add");

        assert!(matches!(
            keychain.change_password(fingerprint, b"wrong", b"new"),
            Err(KeychainError::Decrypt)
        ));
        assert!(keychain.extract_secrets(fingerprint, b"correct").is_ok());
    }

    #[test]
    fn test_change_password_public_key_fails() {
        let mut keychain = Keychain::default();
        let master_pk = SecretKey::from_seed(&mnemonic().to_seed("")).public_key();
        let fingerprint = keychain.add_public_key(&master_pk).expect("add");

        assert!(!keychain.is_password_protected(fingerprint));
        assert!(matches!(
            keychain.change_password(fingerprint, b"", b"pass"),
            Err(KeychainError::NoSecretKey)
        ));
    }

    #[test]
    fn test_protection_survives_reload() {
        let mut keychain = Keychain::default();
        let fingerprint = keychain.add_mnemonic(&mnemonic(), b"pass123").expect("add");
        let reloaded =
            Keychain::from_bytes(&keychain.to_bytes().expect("serialize")).expect("deserialize");

        assert!(reloaded.is_password_protected(fingerprint));
        assert!(reloaded.extract_secrets(fingerprint, b"pass123").is_ok());
    }
}
