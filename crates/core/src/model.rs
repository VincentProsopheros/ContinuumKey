//! What is stored in the vault.

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize, ZeroizeOnDrop};

use crate::{crypto, date, files};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Plan,
    Contact,
    Medical,
    Identity,
    Bank,
    Property,
    Insurance,
    Legal,
    Account,
    Household,
    Note,
}

/// A field offered when creating a record: its label, and whether it starts hidden.
pub type TemplateField = (&'static str, bool);

impl Category {
    pub const ALL: [Self; 11] = [
        Self::Plan,
        Self::Contact,
        Self::Medical,
        Self::Identity,
        Self::Bank,
        Self::Property,
        Self::Insurance,
        Self::Legal,
        Self::Account,
        Self::Household,
        Self::Note,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::Plan => "Emergency plans",
            Self::Contact => "Contacts",
            Self::Medical => "Medical",
            Self::Identity => "Identity documents",
            Self::Bank => "Banking & money",
            Self::Property => "Property & ownership",
            Self::Insurance => "Insurance",
            Self::Legal => "Legal & estate",
            Self::Account => "Digital accounts",
            Self::Household => "Household & utilities",
            Self::Note => "Notes",
        }
    }

    /// What to put here, shown while the category is empty.
    pub fn hint(self) -> &'static str {
        match self {
            Self::Plan => "Where to meet, who does what, and what to do if phones and internet are down.",
            Self::Contact => {
                "Phone numbers and addresses for family, neighbours, doctors and employers. Don't rely on your phone's memory."
            }
            Self::Medical => {
                "Conditions, medication and doses, allergies, blood type and prescriptions for each person, and for pets."
            }
            Self::Identity => {
                "Passports, birth certificates, licences and social security numbers. Attach a scan of each."
            }
            Self::Bank => {
                "Account numbers, branch details and a recent statement for each account, so you can prove what you hold."
            }
            Self::Property => "Deeds, titles, registrations and leases, with photos and receipts for valuables.",
            Self::Insurance => "Policy numbers, cover, and how to claim without a website.",
            Self::Legal => "Wills, powers of attorney, custody and marriage documents, and who holds the originals.",
            Self::Account => "Recovery codes and logins for the accounts you'd need first when services return.",
            Self::Household => "Shut-off valves, meter numbers, supplies and spare keys.",
            Self::Note => "Anything else worth having when you can't look it up.",
        }
    }

    pub fn template(self) -> &'static [TemplateField] {
        match self {
            Self::Plan => &[
                ("Meeting place", false),
                ("Backup meeting place", false),
                ("Out-of-area contact", false),
                ("Radio channel or frequency", false),
            ],
            Self::Contact => &[
                ("Relationship", false),
                ("Phone", false),
                ("Second phone", false),
                ("Address", false),
                ("Email", false),
            ],
            Self::Medical => &[
                ("Date of birth", false),
                ("Blood type", false),
                ("Allergies", false),
                ("Conditions", false),
                ("Medication and dose", false),
                ("Doctor", false),
                ("Pharmacy", false),
            ],
            Self::Identity => &[
                ("Document type", false),
                ("Number", true),
                ("Issued by", false),
                ("Issue date", false),
                ("Where the original is", false),
            ],
            Self::Bank => &[
                ("Institution", false),
                ("Account type", false),
                ("Account number", true),
                ("Routing / sort code", false),
                ("IBAN / SWIFT", false),
                ("Branch phone", false),
                ("Branch address", false),
                ("Last known balance", true),
            ],
            Self::Property => &[
                ("Type", false),
                ("Address or location", false),
                ("Title / deed / VIN number", false),
                ("Registered owner", false),
                ("Lender", false),
                ("Estimated value", false),
                ("Where the original is", false),
            ],
            Self::Insurance => &[
                ("Insurer", false),
                ("Policy number", false),
                ("Covers", false),
                ("Claims phone", false),
                ("Agent", false),
            ],
            Self::Legal => &[
                ("Document type", false),
                ("Lawyer or notary", false),
                ("Phone", false),
                ("Executor or attorney", false),
                ("Where the original is", false),
            ],
            Self::Account => &[
                ("Service", false),
                ("Username", false),
                ("Password", true),
                ("Recovery codes", true),
                ("Recovery email or phone", false),
            ],
            Self::Household => &[
                ("Provider", false),
                ("Account or meter number", false),
                ("Emergency phone", false),
                ("Location", false),
            ],
            Self::Note => &[],
        }
    }
}

#[derive(Clone, Default, PartialEq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Field {
    pub label: String,
    pub value: String,
    /// Shown as dots until revealed.
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Attachment {
    pub id: String,
    /// Each attachment has its own random key, stored only inside the encrypted index.
    pub key: String,
    pub name: String,
    pub size: u64,
    pub added: i64,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Entry {
    pub id: String,
    #[zeroize(skip)]
    pub category: Category,
    pub title: String,
    /// The owner: whose record this is. Empty if nobody has been named. (Vaults store it
    /// as "person", so the name stays.)
    #[serde(default)]
    pub person: String,
    pub fields: Vec<Field>,
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    /// `YYYY-MM-DD` when the document expires or should be checked again.
    #[serde(default)]
    pub expires: String,
    /// Shown on the home screen.
    #[serde(default)]
    pub pinned: bool,
    pub updated: i64,
}

impl Entry {
    pub fn new(category: Category) -> Self {
        Self {
            id: files::hex(&crypto::random::<8>()),
            category,
            title: String::new(),
            person: String::new(),
            fields: category
                .template()
                .iter()
                .map(|(label, hidden)| Field { label: (*label).into(), value: String::new(), hidden: *hidden })
                .collect(),
            notes: String::new(),
            attachments: Vec::new(),
            expires: String::new(),
            pinned: category == Category::Plan,
            updated: date::unix_now(),
        }
    }

    pub fn is_owned_by(&self, owner: &str) -> bool {
        self.person.trim().to_lowercase() == owner.trim().to_lowercase()
    }

    /// Case-insensitive match of every word in `query`. Hidden values aren't searched,
    /// so typing in the search box can't reveal them.
    pub fn matches(&self, query: &str) -> bool {
        let mut text = [&*self.title, &*self.person, &*self.notes, self.category.name()].join("\n");
        for f in &self.fields {
            text.push('\n');
            text.push_str(&f.label);
            if !f.hidden {
                text.push('\n');
                text.push_str(&f.value);
            }
        }
        for a in &self.attachments {
            text.push('\n');
            text.push_str(&a.name);
        }
        let mut lower = text.to_lowercase();
        let hit = query.to_lowercase().split_whitespace().all(|w| lower.contains(w));
        text.zeroize();
        lower.zeroize();
        hit
    }
}

#[derive(Clone, Serialize, Deserialize, Zeroize)]
pub struct Settings {
    pub auto_lock_minutes: u32,
    #[serde(default)]
    pub last_backup: i64,
    #[serde(default)]
    pub last_verified: i64,
    /// Where backups were made, newest first.
    #[serde(default)]
    pub backups: Vec<BackupRecord>,
    /// When the key card was last used, to unlock or to practise.
    #[serde(default)]
    pub last_card_use: i64,
    /// Lets screenshots and screen sharing show this window.
    #[serde(default)]
    pub allow_capture: bool,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Zeroize)]
pub struct BackupRecord {
    pub path: String,
    pub date: i64,
    #[serde(default)]
    pub library: bool,
}

/// A hardware security key that can open the vault. The secret is what the key answers
/// for this vault; see `Index::card_secret` for why it is kept.
#[derive(Clone, PartialEq, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct HardwareKey {
    pub name: String,
    /// Hex, as in the vault header.
    pub credential: String,
    pub secret: String,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            auto_lock_minutes: 5,
            last_backup: 0,
            last_verified: 0,
            backups: Vec::new(),
            last_card_use: 0,
            allow_capture: false,
        }
    }
}

/// The whole encrypted index.
#[derive(Clone, Default, Serialize, Deserialize, Zeroize, ZeroizeOnDrop)]
pub struct Index {
    /// Goes up by one with every save.
    pub generation: u64,
    pub entries: Vec<Entry>,
    #[serde(default)]
    pub settings: Settings,
    /// Kept so the passphrase can be changed without fetching the card. Whoever can
    /// read this already has everything it protects.
    pub card_secret: String,
    #[serde(default)]
    pub totp_secret: Option<String>,
    #[serde(default)]
    pub hardware: Vec<HardwareKey>,
}

impl Index {
    /// Everyone named as an owner, alphabetically, each once whatever the capitalisation.
    pub fn owners(&self) -> Vec<String> {
        let mut all: Vec<String> =
            self.entries.iter().map(|e| e.person.trim().to_owned()).filter(|p| !p.is_empty()).collect();
        all.sort_by_cached_key(|p| p.to_lowercase());
        all.dedup_by_key(|p| p.to_lowercase());
        all
    }
}

/// Things most households will need, and the category that covers them.
pub const ESSENTIALS: &[(Category, &str)] = &[
    (Category::Plan, "A household emergency plan"),
    (Category::Contact, "Key phone numbers and addresses"),
    (Category::Medical, "Medical details for each person"),
    (Category::Identity, "Scans of identity documents"),
    (Category::Bank, "Bank accounts and a recent statement"),
    (Category::Property, "Proof of ownership for home and vehicles"),
    (Category::Insurance, "Insurance policies"),
    (Category::Legal, "Wills and powers of attorney"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ignores_hidden_values() {
        let mut e = Entry::new(Category::Bank);
        e.title = "Joint Checking".into();
        e.fields[2].value = "99887766".into();
        e.fields[0].value = "First Bank".into();
        assert!(e.matches("joint BANK"));
        assert!(e.matches(""));
        assert!(!e.matches("99887766"));
        assert!(!e.matches("joint savings"));
    }
}
