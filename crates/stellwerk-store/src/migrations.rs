//! Schema migration. Stored as SQL files and embedded in the binary through
//! `include_str!`, therefore the applied migration goes with the program:
//! Offline installation is independent of the presence of the migration directory.

/// The order is important: applied strictly by the name of the file, without gaps.
pub const MIGRATIONS: &[(&str, &str)] = &[
    ("0001_init", include_str!("migrations/0001_init.sql")),
    ("0002_indexes", include_str!("migrations/0002_indexes.sql")),
    ("0003_payload", include_str!("migrations/0003_payload.sql")),
    ("0004_data", include_str!("migrations/0004_data.sql")),
    (
        "0005_trust_v2",
        include_str!("migrations/0005_trust_v2.sql"),
    ),
    ("0006_fleet", include_str!("migrations/0006_fleet.sql")),
];
