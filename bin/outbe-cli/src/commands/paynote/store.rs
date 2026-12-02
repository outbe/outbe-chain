//! Local PayNote state: the wallet keys and the secrets of every note.
//!
//! The files hold secrets only. Whether a note is on chain or spent is always
//! asked from the pool, so no local status can go stale.

use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::PathBuf;

use alloy_primitives::{Address, B256, U256};
use eyre::{ensure, Result, WrapErr};
use outbe_paynote::client::{LockedNote, Note, ReceiverBundle};
use outbe_paynote::Field;
use outbe_zk::codec::{field_from_b256, field_from_be32, field_to_b256, public_key_from_secret};
use outbe_zk::primitive::curve::{base_to_scalar, Scalar};
use rand::RngCore;
use serde::{de::DeserializeOwned, Deserialize, Serialize};

const WALLET_FILE: &str = "wallet.json";
const NOTES_FILE: &str = "notes.json";

pub fn word(field: &Field) -> Result<B256> {
    Ok(field_to_b256(field)?)
}

/// A fresh non-zero secret from the operating system.
pub fn random_field() -> Field {
    loop {
        let mut bytes = [0u8; 32];
        rand::rngs::OsRng.fill_bytes(&mut bytes);
        let field = field_from_be32(&bytes);
        if field != Field::from(0u64) {
            return field;
        }
    }
}

/// The long-lived keys behind the receiver bundle.
#[derive(Serialize, Deserialize)]
pub struct Wallet {
    pub chain_id: u64,
    /// Its `note_sn` is the `recipient_pk` that senders lock notes to.
    receive_key: B256,
    /// Opens the announcements of incoming transfers.
    view_secret: B256,
    /// secp256k1 secret that signs changes of this wallet's handles. It never
    /// sends a transaction. Created by the first `register`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_key: Option<B256>,
}

impl Wallet {
    fn create(chain_id: u64) -> Result<Self> {
        Ok(Self {
            chain_id,
            receive_key: word(&random_field())?,
            view_secret: word(&random_field())?,
            owner_key: None,
        })
    }

    pub fn receive_key(&self) -> Result<Field> {
        Ok(field_from_b256(&self.receive_key)?)
    }

    pub fn view_secret(&self) -> Result<Scalar> {
        Ok(base_to_scalar(&field_from_b256(&self.view_secret)?))
    }

    pub fn recipient_pk(&self) -> Result<Field> {
        Ok(outbe_paynote::hash::note_sn(self.receive_key()?)?)
    }

    pub fn bundle(&self) -> Result<ReceiverBundle> {
        Ok(ReceiverBundle {
            chain_id: self.chain_id,
            recipient_pk: self.recipient_pk()?,
            view_key: public_key_from_secret(&self.view_secret()?),
        })
    }
}

/// The secrets of one note, as stored.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Saved {
    Ordinary {
        key: B256,
        asset: Address,
        amount: U256,
    },
    Locked {
        recipient_pk: B256,
        sender_serial: B256,
        rho: B256,
        deadline: u64,
        asset: Address,
        amount: U256,
    },
}

impl Saved {
    pub fn ordinary(note: &Note) -> Result<Self> {
        Ok(Self::Ordinary {
            key: word(&note.key)?,
            asset: note.asset,
            amount: note.amount,
        })
    }

    pub fn locked(note: &LockedNote) -> Result<Self> {
        Ok(Self::Locked {
            recipient_pk: word(&note.recipient_pk)?,
            sender_serial: word(&note.sender_serial)?,
            rho: word(&note.rho)?,
            deadline: note.deadline,
            asset: note.asset,
            amount: note.amount,
        })
    }
}

/// A stored note with its commitment and nullifier recomputed.
pub enum Held {
    Ordinary(Note),
    Locked(LockedNote),
}

impl Held {
    fn load(chain_id: u64, saved: &Saved) -> Result<Self> {
        let field = |word: &B256| field_from_b256(word);
        Ok(match saved {
            Saved::Ordinary { key, asset, amount } => {
                Self::Ordinary(Note::new(chain_id, field(key)?, *asset, *amount)?)
            }
            Saved::Locked {
                recipient_pk,
                sender_serial,
                rho,
                deadline,
                asset,
                amount,
            } => Self::Locked(LockedNote::new(
                chain_id,
                (field(recipient_pk)?, field(sender_serial)?, field(rho)?),
                *deadline,
                *asset,
                *amount,
            )?),
        })
    }

    pub fn commitment(&self) -> Result<B256> {
        match self {
            Self::Ordinary(note) => word(&note.commitment),
            Self::Locked(note) => word(&note.commitment),
        }
    }

    pub fn nullifier(&self) -> Result<B256> {
        match self {
            Self::Ordinary(note) => word(&note.nullifier),
            Self::Locked(note) => word(&note.nullifier),
        }
    }

    pub fn asset(&self) -> Address {
        match self {
            Self::Ordinary(note) => note.asset,
            Self::Locked(note) => note.asset,
        }
    }

    pub fn amount(&self) -> U256 {
        match self {
            Self::Ordinary(note) => note.amount,
            Self::Locked(note) => note.amount,
        }
    }
}

/// The one note whose commitment starts with the hex `prefix`.
pub fn find<'a>(notes: &'a [Held], prefix: &str) -> Result<&'a Held> {
    let prefix = prefix.trim_start_matches("0x").to_lowercase();
    ensure!(!prefix.is_empty(), "note commitment prefix is empty");
    let mut found = None;
    for note in notes {
        if hex::encode(note.commitment()?).starts_with(&prefix) {
            ensure!(found.is_none(), "several notes start with 0x{prefix}");
            found = Some(note);
        }
    }
    found.ok_or_else(|| eyre::eyre!("no local note starts with 0x{prefix}"))
}

pub fn find_ordinary<'a>(notes: &'a [Held], prefix: &str) -> Result<&'a Note> {
    match find(notes, prefix)? {
        Held::Ordinary(note) => Ok(note),
        Held::Locked(_) => Err(eyre::eyre!(
            "note {prefix} is locked; resolve the transfer first"
        )),
    }
}

pub fn find_locked<'a>(notes: &'a [Held], prefix: &str) -> Result<&'a LockedNote> {
    match find(notes, prefix)? {
        Held::Locked(note) => Ok(note),
        Held::Ordinary(_) => Err(eyre::eyre!("note {prefix} is not a locked transfer")),
    }
}

/// The directory that holds the JSON files. Owner-only, like the files.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn open(dir: PathBuf) -> Result<Self> {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)
            .wrap_err_with(|| format!("failed to create {}", dir.display()))?;
        Ok(Self { dir })
    }

    /// `None` when the file does not exist yet.
    pub fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let path = self.dir.join(name);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error).wrap_err_with(|| format!("failed to read {}", path.display()))
            }
        };
        serde_json::from_str(&text)
            .map(Some)
            .wrap_err_with(|| format!("{} is not valid", path.display()))
    }

    /// Replace the file in one step, so a crash leaves the old or the new content.
    pub fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        let path = self.dir.join(name);
        let temporary = self.dir.join(format!(".{name}.tmp"));
        let mut file = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&temporary)
            .wrap_err_with(|| format!("failed to write {}", temporary.display()))?;
        file.write_all(serde_json::to_string_pretty(value)?.as_bytes())?;
        file.sync_all()?;
        fs::rename(&temporary, &path)
            .wrap_err_with(|| format!("failed to write {}", path.display()))
    }

    /// The wallet for `chain_id`, created on first use.
    pub fn wallet(&self, chain_id: u64) -> Result<Wallet> {
        let wallet = match self.read::<Wallet>(WALLET_FILE)? {
            Some(wallet) => wallet,
            None => {
                let wallet = Wallet::create(chain_id)?;
                self.write(WALLET_FILE, &wallet)?;
                wallet
            }
        };
        ensure!(
            wallet.chain_id == chain_id,
            "{} belongs to chain {}, the node is on chain {chain_id}",
            self.dir.display(),
            wallet.chain_id
        );
        Ok(wallet)
    }

    /// The key that owns this wallet's handles, created on first use.
    pub fn owner_key(&self, chain_id: u64) -> Result<B256> {
        let mut wallet = self.wallet(chain_id)?;
        if let Some(key) = wallet.owner_key {
            return Ok(key);
        }
        // A non-zero BN254 field word is below the secp256k1 group order, so
        // it is a valid secret there too.
        let key = word(&random_field())?;
        wallet.owner_key = Some(key);
        self.write(WALLET_FILE, &wallet)?;
        Ok(key)
    }

    pub fn notes(&self, chain_id: u64) -> Result<Vec<Held>> {
        let saved: Vec<Saved> = self.read(NOTES_FILE)?.unwrap_or_default();
        saved
            .iter()
            .map(|saved| Held::load(chain_id, saved))
            .collect()
    }

    /// Record notes. Call it before sending the transaction that creates them.
    pub fn add(&self, notes: impl IntoIterator<Item = Saved>) -> Result<()> {
        let mut saved: Vec<Saved> = self.read(NOTES_FILE)?.unwrap_or_default();
        for note in notes {
            if !saved.contains(&note) {
                saved.push(note);
            }
        }
        self.write(NOTES_FILE, &saved)
    }
}
