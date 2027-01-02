//! Encryption in the format of [age](https://age-encryption.org), with a password or
//! to public keys, also post-quantum ones. The `age` command can open the files.

use crate::error::{Result, bail, err};
use crate::settings::{Secret, Settings};
use std::io::{self, BufRead, Read, Write};

pub const MAGIC: &[u8] = b"age-encryption.org/v1";
pub const SUFFIX: &str = ".age";

/// A new pair of keys: the private one, and the public one for `encrypt-to`.
#[derive(Clone, Debug)]
pub struct KeyPair {
    pub private: Secret,
    pub public: String,
}

impl KeyPair {
    /// Shows the private key. Keep it where the backups are not.
    pub fn private_key(&self) -> &str {
        self.private.expose()
    }
}

#[cfg(feature = "crypto")]
mod imp {
    use super::*;
    use age::secrecy::{ExposeSecret, SecretString};
    use age::stream::{StreamReader, StreamWriter};
    use std::sync::Arc;

    type Recipient = Box<dyn age::Recipient + Send + Sync>;
    type Identity = Arc<dyn age::Identity + Send + Sync>;

    /// How much work the password of a file may take, as a power of two. It is the limit of
    /// the program `age` too. The library would measure for a moment how fast this computer
    /// is, and refuse good files where it is slow or has much to do.
    const MOST_WORK: u8 = 22;

    /// Makes a pair of keys that quantum computers cannot break either (ML-KEM-768
    /// together with X25519).
    pub fn keygen() -> KeyPair {
        let identity = age::pq::Identity::generate();
        KeyPair {
            public: identity.to_public().to_string(),
            private: Secret::new(identity.to_string().expose_secret()),
        }
    }

    /// To whom files are encrypted.
    pub enum Sealer {
        Keys(Vec<Recipient>),
        Password(SecretString),
    }

    impl Sealer {
        pub fn from(settings: &Settings) -> Result<Option<Self>> {
            if let Some(password) = &settings.password {
                return Ok(Some(Self::Password(password.expose().to_string().into())));
            }
            let keys = &settings.encrypt_to;
            if keys.is_empty() {
                return Ok(None);
            }
            let parsed = keys
                .iter()
                .map(|key| recipient(key))
                .collect::<Result<Vec<_>>>()?;
            // The format forbids it, as the weaker one would decide.
            let quantum = keys.iter().filter(|key| key.starts_with("age1pq1")).count();
            if quantum > 0 && quantum < keys.len() {
                bail!(
                    Usage,
                    "post-quantum keys (age1pq1…) cannot be used together with others"
                );
            }
            Ok(Some(Self::Keys(parsed)))
        }

        pub fn to_key(public: &str) -> Result<Self> {
            Ok(Self::Keys(vec![recipient(public)?]))
        }

        fn wrap<W: Write>(&self, out: W) -> Result<StreamWriter<W>> {
            let encryptor = match self {
                Self::Password(password) => age::Encryptor::with_user_passphrase(password.clone()),
                Self::Keys(keys) => {
                    let keys = keys.iter().map(|key| &**key as &dyn age::Recipient);
                    age::Encryptor::with_recipients(keys)
                        .map_err(|e| err!(Usage, "encryption: {e}"))?
                }
            };
            Ok(encryptor.wrap_output(out)?)
        }
    }

    #[allow(deprecated, reason = "people have such keys")]
    fn recipient(key: &str) -> Result<Recipient> {
        if key.starts_with("AGE-SECRET-KEY-") {
            bail!(
                Usage,
                "encrypt-to takes the public key, which starts with age1, not the private one"
            );
        }
        if let Ok(key) = key.parse::<age::pq::Recipient>() {
            return Ok(Box::new(key));
        }
        match key.parse::<age::x25519::Recipient>() {
            Ok(key) => Ok(Box::new(key)),
            Err(_) => bail!(Usage, "{key} is no public key such as age1pq1… or age1…"),
        }
    }

    fn identity(key: &str) -> Option<Identity> {
        if let Ok(key) = key.parse::<age::pq::Identity>() {
            return Some(Arc::new(key));
        }
        key.parse::<age::x25519::Identity>()
            .ok()
            .map(|key| Arc::new(key) as _)
    }

    /// Encrypts, or passes on.
    pub enum Sealed<W: Write> {
        Plain(W),
        Age(StreamWriter<W>),
    }

    impl<W: Write> Sealed<W> {
        pub fn new(out: W, sealer: Option<&Sealer>) -> Result<Self> {
            Ok(match sealer {
                Some(sealer) => Self::Age(sealer.wrap(out)?),
                None => Self::Plain(out),
            })
        }

        pub fn finish(self) -> Result<W> {
            Ok(match self {
                Self::Plain(out) => out,
                Self::Age(out) => out.finish()?,
            })
        }
    }

    impl<W: Write> Write for Sealed<W> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            match self {
                Self::Plain(out) => out.write(data),
                Self::Age(out) => out.write(data),
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            match self {
                Self::Plain(out) => out.flush(),
                Self::Age(out) => out.flush(),
            }
        }
    }

    /// What encrypted files can be opened with.
    #[derive(Clone, Default)]
    pub struct Keys {
        identities: Vec<Identity>,
    }

    impl Keys {
        pub fn from(settings: &Settings) -> Result<Self> {
            let mut identities: Vec<Identity> = Vec::new();
            for given in &settings.identity {
                let given = given.expose();
                let text = match given.contains("AGE-SECRET-KEY-") {
                    true => given.to_string(),
                    false => std::fs::read_to_string(given).map_err(|e| {
                        crate::Error::from(e).context(format_args!("identity {given}"))
                    })?,
                };
                let keys = text.lines().map(str::trim);
                let keys = keys.filter(|line| !line.is_empty() && !line.starts_with('#'));
                for key in keys {
                    let key = identity(key).ok_or_else(|| {
                        err!(
                            Usage,
                            "identity: there is something else than a key AGE-SECRET-KEY-…"
                        )
                    })?;
                    identities.push(key);
                }
            }
            if let Some(password) = &settings.password {
                let password = password.expose().to_string().into();
                let mut identity = age::scrypt::Identity::new(password);
                identity.set_max_work_factor(MOST_WORK);
                identities.push(Arc::new(identity));
            }
            Ok(Self { identities })
        }

        pub fn is_empty(&self) -> bool {
            self.identities.is_empty()
        }

        pub fn with(&self, private: &str) -> Result<Self> {
            let key = identity(private.trim())
                .ok_or_else(|| err!(Corrupt, "the key of the backup is damaged"))?;
            let mut identities = self.identities.clone();
            identities.insert(0, key);
            Ok(Self { identities })
        }

        pub fn open<R: BufRead>(&self, input: R) -> Result<StreamReader<R>> {
            use age::DecryptError::*;
            let damaged =
                |e: age::DecryptError| err!(Corrupt, "the encrypted file is damaged: {e}");
            let decryptor = age::Decryptor::new_buffered(input).map_err(|e| match e {
                Io(e) => e.into(),
                e => damaged(e),
            })?;
            let password = decryptor.is_scrypt();
            if self.identities.is_empty() {
                let e = err!(Authentication, "the backup is encrypted");
                return Err(e.with_hint(match password {
                    true => "give the password with --password",
                    false => "give the private key with --identity",
                }));
            }
            let keys = self
                .identities
                .iter()
                .map(|key| &**key as &dyn age::Identity);
            decryptor.decrypt(keys).map_err(|e| match e {
                Io(e) => e.into(),
                NoMatchingKeys | DecryptionFailed | KeyDecryptionFailed => {
                    err!(
                        Authentication,
                        "the backup was encrypted with another {}",
                        match password {
                            true => "password",
                            false => "key",
                        }
                    )
                }
                ExcessiveWork { required, .. } => err!(
                    Incompatible,
                    "the password of this file takes 2^{required} steps, and drain does at most 2^{MOST_WORK}"
                ),
                e => damaged(e),
            })
        }
    }
}

#[cfg(not(feature = "crypto"))]
mod imp {
    use super::*;

    pub enum Sealer {}

    impl Sealer {
        pub fn from(_: &Settings) -> Result<Option<Self>> {
            Ok(None)
        }

        pub fn to_key(_: &str) -> Result<Self> {
            bail!(Usage, "this drain was built without encryption")
        }
    }

    pub struct Sealed<W: Write>(W);

    impl<W: Write> Sealed<W> {
        pub fn new(out: W, _: Option<&Sealer>) -> Result<Self> {
            Ok(Self(out))
        }

        pub fn finish(self) -> Result<W> {
            Ok(self.0)
        }
    }

    impl<W: Write> Write for Sealed<W> {
        fn write(&mut self, data: &[u8]) -> io::Result<usize> {
            self.0.write(data)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    #[derive(Clone, Default)]
    pub struct Keys;

    impl Keys {
        pub fn from(_: &Settings) -> Result<Self> {
            Ok(Self)
        }

        pub fn is_empty(&self) -> bool {
            true
        }

        pub fn with(&self, _: &str) -> Result<Self> {
            Ok(Self)
        }

        pub fn open<R: BufRead>(&self, _: R) -> Result<R> {
            bail!(
                Usage,
                "the backup is encrypted, and this drain was built without encryption"
            )
        }
    }
}

#[cfg(feature = "crypto")]
pub use imp::keygen;
pub use imp::{Keys, Sealed, Sealer};

/// Encrypts something small.
pub fn seal_bytes(data: &[u8], sealer: Option<&Sealer>) -> Result<Vec<u8>> {
    let mut out = Sealed::new(Vec::new(), sealer)?;
    out.write_all(data)?;
    out.finish()
}

/// Reads something small, encrypted or not.
pub fn open_bytes(data: &[u8], keys: &Keys) -> Result<Vec<u8>> {
    if !data.starts_with(MAGIC) {
        return Ok(data.to_vec());
    }
    let mut out = Vec::new();
    keys.open(data)?
        .read_to_end(&mut out)
        .map_err(crate::codec::broken)?;
    Ok(out)
}

#[cfg(all(test, feature = "crypto"))]
mod tests {
    use super::*;
    use crate::ErrorKind;

    fn settings(text: &str) -> Settings {
        let mut s = Settings::default();
        s.read(text).unwrap();
        s
    }

    fn kind<T>(result: Result<T>) -> ErrorKind {
        result.err().unwrap().kind()
    }

    #[test]
    fn keys() {
        let (a, b) = (keygen(), keygen());
        assert!(a.public.starts_with("age1pq1"));
        let to = settings(&format!("encrypt-to {}\nencrypt-to {}", a.public, b.public));
        let sealer = Sealer::from(&to).unwrap();
        let mut sealed = seal_bytes(b"data", sealer.as_ref()).unwrap();
        for pair in [&a, &b] {
            let keys = settings(&format!("identity {}", pair.private_key()));
            let keys = Keys::from(&keys).unwrap();
            assert_eq!(open_bytes(&sealed, &keys).unwrap(), b"data");
        }
        let other = Keys::default().with(keygen().private_key()).unwrap();
        assert_eq!(kind(open_bytes(&sealed, &other)), ErrorKind::Authentication);
        assert_eq!(
            kind(open_bytes(&sealed, &Keys::default())),
            ErrorKind::Authentication
        );
        *sealed.last_mut().unwrap() ^= 1;
        let right = Keys::default().with(a.private_key()).unwrap();
        assert_eq!(kind(open_bytes(&sealed, &right)), ErrorKind::Corrupt);
    }

    #[test]
    fn classic_keys() {
        // From the documentation of age.
        const PUBLIC: &str = "age1t7rxyev2z3rw82stdlrrepyc39nvn86l5078zqkf5uasdy86jp6svpy7pa";
        const PRIVATE: &str =
            "AGE-SECRET-KEY-1GQ9778VQXMMJVE8SK7J6VT8UJ4HDQAJUVSFCWCM02D8GEWQ72PVQ2Y5J33";
        let sealer = Sealer::from(&settings(&format!("encrypt-to {PUBLIC}"))).unwrap();
        let sealed = seal_bytes(b"data", sealer.as_ref()).unwrap();
        let keys = Keys::default().with(PRIVATE).unwrap();
        assert_eq!(open_bytes(&sealed, &keys).unwrap(), b"data");
        let mixed = settings(&format!(
            "encrypt-to {PUBLIC}\nencrypt-to {}",
            keygen().public
        ));
        assert_eq!(kind(Sealer::from(&mixed)), ErrorKind::Usage);
        let private = settings(&format!("encrypt-to {PRIVATE}"));
        assert_eq!(kind(Sealer::from(&private)), ErrorKind::Usage);
    }

    #[test]
    fn password() {
        let sealer = Sealer::from(&settings("password secret")).unwrap();
        let sealed = seal_bytes(b"data", sealer.as_ref()).unwrap();
        let right = Keys::from(&settings("password secret")).unwrap();
        assert_eq!(open_bytes(&sealed, &right).unwrap(), b"data");
        let wrong = Keys::from(&settings("password other")).unwrap();
        assert_eq!(kind(open_bytes(&sealed, &wrong)), ErrorKind::Authentication);
    }
}
