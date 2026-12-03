//! The hosts this client attaches when nothing on the command line says
//! otherwise: the set that was attached when it last ran.
//!
//! One row in the client's database, holding the whole list in attachment
//! order, which is the order hosts are listed in and nothing more. The
//! list is rewritten whole on every attach and detach, so what is saved is
//! always exactly what is attached.

use redb::{TableDefinition, TableHandle as _};
use rho_db::{RhoDb, Sen, SenValue};
use senax_encoder::{Decode, Encode};

use crate::{AttachTarget, HostSpec, IrohAccess};

const SAVED: TableDefinition<(), Sen<SavedHosts>> = TableDefinition::new("rho_hosts_saved_v1");

#[derive(Clone, Debug, Default, PartialEq, Eq, Encode, Decode)]
struct SavedHosts {
    hosts: Vec<SavedHost>,
}

#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
struct SavedHost {
    name: String,
    target: SavedTarget,
}

/// [`AttachTarget`] as it is written down. The iroh endpoint id is kept in
/// its printed form, so a row this build cannot parse is a row to skip
/// rather than a file that will not open.
#[derive(Clone, Debug, PartialEq, Eq, Encode, Decode)]
enum SavedTarget {
    /// A local host by its socket, from before the IPC transport: read as
    /// the runtime directory the socket was in (`temp-migration`).
    Unix {
        path: String,
    },
    Local {
        runtime_dir: String,
    },
    Iroh {
        endpoint_id: String,
        ssh_destination: String,
        remote_rho: String,
    },
    IrohFido {
        endpoint_id: String,
    },
    IrohPq {
        endpoint_id: String,
        routing_id: Option<String>,
        ssh_destination: String,
        remote_rho: String,
    },
    IrohFidoPq {
        endpoint_id: String,
        routing_id: Option<String>,
    },
}

impl SavedHost {
    fn from_spec(spec: &HostSpec) -> Self {
        let target = match &spec.target {
            AttachTarget::Local { runtime_dir } => SavedTarget::Local {
                runtime_dir: runtime_dir.to_string_lossy().into_owned(),
            },
            AttachTarget::Iroh {
                endpoint_id,
                routing_id,
                access,
            } => match access {
                IrohAccess::Ssh {
                    ssh_destination,
                    remote_rho,
                } => SavedTarget::IrohPq {
                    endpoint_id: endpoint_id.to_string(),
                    routing_id: routing_id.map(|id| id.to_string()),
                    ssh_destination: ssh_destination.clone(),
                    remote_rho: remote_rho.clone(),
                },
                // The key is spent once the host has seen it.
                IrohAccess::Fido | IrohAccess::Link { .. } => SavedTarget::IrohFidoPq {
                    endpoint_id: endpoint_id.to_string(),
                    routing_id: routing_id.map(|id| id.to_string()),
                },
            },
        };
        Self {
            name: spec.name.clone(),
            target,
        }
    }

    fn into_spec(self) -> Result<HostSpec, String> {
        let target = match self.target {
            SavedTarget::Unix { path } => AttachTarget::Local {
                runtime_dir: std::path::Path::new(&path)
                    .parent()
                    .ok_or_else(|| format!("socket {path} has no directory"))?
                    .to_owned(),
            },
            SavedTarget::Local { runtime_dir } => AttachTarget::Local {
                runtime_dir: std::path::PathBuf::from(runtime_dir),
            },
            SavedTarget::Iroh { .. } | SavedTarget::IrohFido { .. } => {
                return Err(
                    "saved host predates post-quantum ML-DSA-65 identity; re-attach with a fresh pairing link"
                        .to_owned(),
                );
            }
            SavedTarget::IrohPq {
                endpoint_id,
                routing_id,
                ssh_destination,
                remote_rho,
            } => AttachTarget::Iroh {
                endpoint_id: endpoint_id
                    .parse()
                    .map_err(|error| format!("invalid iroh endpoint id: {error}"))?,
                routing_id: routing_id
                    .map(|s| {
                        s.parse()
                            .map_err(|error| format!("invalid relay routing id: {error}"))
                    })
                    .transpose()?,
                access: IrohAccess::Ssh {
                    ssh_destination,
                    remote_rho,
                },
            },
            SavedTarget::IrohFidoPq {
                endpoint_id,
                routing_id,
            } => AttachTarget::Iroh {
                endpoint_id: endpoint_id
                    .parse()
                    .map_err(|error| format!("invalid iroh endpoint id: {error}"))?,
                routing_id: routing_id
                    .map(|s| {
                        s.parse()
                            .map_err(|error| format!("invalid relay routing id: {error}"))
                    })
                    .transpose()?,
                access: IrohAccess::Fido,
            },
        };
        Ok(HostSpec {
            name: self.name,
            target,
        })
    }
}

/// The hosts saved by the last run, in attachment order. Nothing saved is
/// an empty list, and so is a database from before the table existed. A
/// row that does not parse is logged and dropped; the others still attach.
pub fn load(db: &RhoDb) -> Vec<HostSpec> {
    let read = db.read();
    if !read.has_table(SAVED.name()) {
        return Vec::new();
    }
    let table = read.open_table(SAVED);
    let Some(saved) = table.get(()) else {
        return Vec::new();
    };
    let saved = saved.value().into_owned();
    saved
        .hosts
        .into_iter()
        .filter_map(|host| {
            let name = host.name.clone();
            match host.into_spec() {
                Ok(spec) => Some(spec),
                Err(error) => {
                    tracing::warn!(host = %name, %error, "a saved host could not be read and is not attached");
                    None
                }
            }
        })
        .collect()
}

/// Writes the attached set down, replacing whatever was saved. Called on
/// the thread that attaches and detaches, and blocking there: the row is
/// a few hundred bytes and the user has just typed a command, so the
/// commit's fsync is paid where the action happened rather than raced
/// against the next one.
pub fn save<'a>(db: &RhoDb, hosts: impl IntoIterator<Item = &'a HostSpec>) {
    let saved = SavedHosts {
        hosts: hosts.into_iter().map(SavedHost::from_spec).collect(),
    };
    futures::executor::block_on(async {
        let mut write = db.write().await;
        write
            .open_table(SAVED)
            .insert((), SenValue::borrowed(&saved));
        write.commit();
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn iroh_spec(name: &str) -> HostSpec {
        let secret = iroh::SecretKey::from([7; 32]);
        HostSpec {
            name: name.to_owned(),
            target: AttachTarget::Iroh {
                endpoint_id: secret.public(),
                routing_id: Some(secret.derive_routing_key().public()),
                access: IrohAccess::Ssh {
                    ssh_destination: "fern".to_owned(),
                    remote_rho: "/opt/rho/bin/rho".to_owned(),
                },
            },
        }
    }

    fn describe(spec: &HostSpec) -> String {
        let target = match &spec.target {
            AttachTarget::Local { runtime_dir } => format!("local:{}", runtime_dir.display()),
            AttachTarget::Iroh {
                endpoint_id,
                routing_id,
                access,
            } => {
                let route = routing_id
                    .map(|id| format!(".{id}"))
                    .unwrap_or_default();
                match access {
                    IrohAccess::Ssh {
                        ssh_destination,
                        remote_rho,
                    } => format!("iroh:{endpoint_id}{route}@{ssh_destination} via {remote_rho}"),
                    IrohAccess::Fido => format!("iroh:{endpoint_id}{route} via security key"),
                    IrohAccess::Link { .. } => {
                        format!("iroh:{endpoint_id}{route} via a pairing link")
                    }
                }
            }
        };
        format!("{}={target}", spec.name)
    }

    /// What was attached is what the next start attaches, in the same
    /// order.

    #[test]
    fn the_saved_set_comes_back_in_attachment_order() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        assert!(load(&db).is_empty(), "a fresh database saves nothing");

        let fido_secret = iroh::SecretKey::from([9; 32]);
        let specs = vec![
            iroh_spec("fern"),
            HostSpec {
                name: "fido".to_owned(),
                target: AttachTarget::Iroh {
                    endpoint_id: fido_secret.public(),
                    routing_id: Some(fido_secret.derive_routing_key().public()),
                    access: IrohAccess::Fido,
                },
            },
            HostSpec {
                name: "local".to_owned(),
                target: AttachTarget::Local {
                    runtime_dir: "/run/user/1000/rho".into(),
                },
            },
        ];
        save(&db, &specs);
        let loaded = load(&db);
        assert_eq!(
            loaded.iter().map(describe).collect::<Vec<_>>(),
            specs.iter().map(describe).collect::<Vec<_>>()
        );

        // A detach rewrites the whole row; nothing of the old set lingers.
        save(&db, &specs[2..]);
        assert_eq!(
            load(&db).iter().map(describe).collect::<Vec<_>>(),
            vec![describe(&specs[2])]
        );
        save(&db, &[]);
        assert!(
            load(&db).is_empty(),
            "detaching the last host saves an empty set"
        );
    }
    /// A host attached from a pairing link comes back by its identity alone:
    /// the key was spent when the host saw it.
    #[test]
    fn a_linked_host_is_saved_without_its_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(dir.path()).unwrap();
        let secret = iroh::SecretKey::from([5; 32]);
        let endpoint_id = secret.public();
        let routing_id = secret.derive_routing_key().public();
        let linked = HostSpec {
            name: "m2sh".to_owned(),
            target: AttachTarget::Iroh {
                endpoint_id,
                routing_id: Some(routing_id),
                access: IrohAccess::Link {
                    key: "ab".repeat(32).parse().unwrap(),
                },
            },
        };
        save(&db, [&linked]);
        let loaded = load(&db);
        assert_eq!(
            loaded.iter().map(describe).collect::<Vec<_>>(),
            [format!("m2sh=iroh:{endpoint_id}.{routing_id} via security key")]
        );
    }

    /// A host saved by its socket comes back as the directory the socket
    /// was in (`temp-migration`).
    #[test]
    fn a_socket_row_is_read_as_its_runtime_directory() {
        let db_dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(db_dir.path()).unwrap();
        let old = SavedHosts {
            hosts: vec![SavedHost {
                name: "here".into(),
                target: SavedTarget::Unix {
                    path: "/run/user/1000/rho/rho.sock".into(),
                },
            }],
        };
        futures::executor::block_on(async {
            let mut write = db.write().await;
            write.open_table(SAVED).insert((), SenValue::borrowed(&old));
            write.commit();
        });
        assert_eq!(
            load(&db).iter().map(describe).collect::<Vec<_>>(),
            ["here=local:/run/user/1000/rho"]
        );
    }

    #[test]
    fn legacy_ed25519_rows_without_pq_identity_are_dropped() {
        let db_dir = tempfile::tempdir().unwrap();
        let db = rho_db::client::open(db_dir.path()).unwrap();
        let id = iroh::SecretKey::from([3; 32]).public();
        let old = SavedHosts {
            hosts: vec![SavedHost {
                name: "legacy".into(),
                target: SavedTarget::Iroh {
                    endpoint_id: id.to_string(),
                    ssh_destination: "older-host".into(),
                    remote_rho: "/bin/rho".into(),
                },
            }],
        };
        futures::executor::block_on(async {
            let mut write = db.write().await;
            write.open_table(SAVED).insert((), SenValue::borrowed(&old));
            write.commit();
        });
        assert!(load(&db).is_empty());
    }
}
