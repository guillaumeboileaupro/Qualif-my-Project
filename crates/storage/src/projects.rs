//! Projets enregistrés, instantanés par version et documents reçus (F01, F02 ; T04).

use qmp_contracts::{
    api::{ProjectId, ProjectSource, ReceiptStatus},
    gateway::ArtifactRef,
};
use qmp_domain::{CommitSha, DocumentKind, GitRef, Provenance, RelativeDocPath};
use sqlx::Row;
use uuid::Uuid;

use crate::{Storage, StorageError, VersionId, artifact_ref, collect_unreferenced, now};

/// Document à enregistrer (voir [`Storage::put_documents`]).
#[derive(Debug, Clone, Copy)]
pub struct NewDocument<'a> {
    pub path: &'a RelativeDocPath,
    pub kind: DocumentKind,
    pub provenance: Provenance,
    pub content: &'a [u8],
}

/// Document tel que persisté ; le contenu est un artefact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocumentRecord {
    pub path: RelativeDocPath,
    pub kind: DocumentKind,
    pub provenance: Provenance,
    pub sha256: ArtifactRef,
}

/// Projet tel que persisté.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRecord {
    pub id: ProjectId,
    pub source: ProjectSource,
    pub git_ref: Option<GitRef>,
    pub github_id: Option<u64>,
}

/// Nom persistant d'une valeur d'énumération sérialisée en chaîne `snake_case`.
fn enum_str<T: serde::Serialize>(value: &T) -> Result<String, StorageError> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => Ok(s),
        _ => Err(StorageError::Corrupted("enumeration".to_owned())),
    }
}

fn enum_parse<T: serde::de::DeserializeOwned>(value: String) -> Result<T, StorageError> {
    serde_json::from_value(serde_json::Value::String(value))
        .map_err(|e| StorageError::Corrupted(e.to_string()))
}

fn corrupted(e: impl std::fmt::Display) -> StorageError {
    StorageError::Corrupted(e.to_string())
}

impl Storage {
    /// Enregistre un dépôt, ou retrouve celui déjà enregistré pour la même source (idempotent).
    /// La ref et l'identifiant GitHub sont mis à jour ; un identifiant inconnu n'efface pas
    /// l'identifiant déjà connu. Renvoie l'identifiant et `true` s'il vient d'être créé.
    ///
    /// # Errors
    /// Erreur de base de données.
    pub async fn register_project(
        &self,
        source: &ProjectSource,
        git_ref: &GitRef,
        github_id: Option<u64>,
    ) -> Result<(ProjectId, bool), StorageError> {
        let source_json = serde_json::to_string(source).map_err(corrupted)?;
        let github_id = github_id
            .map(i64::try_from)
            .transpose()
            .map_err(|_| StorageError::Corrupted("github_id".to_owned()))?;
        let git_ref = git_ref.as_str();
        let mut tx = self.write_tx().await?;
        let existing: Option<String> =
            sqlx::query_scalar("SELECT id FROM projects WHERE source_json = ?")
                .bind(&source_json)
                .fetch_optional(&mut *tx)
                .await?;
        let result = if let Some(id) = existing {
            sqlx::query(
                "UPDATE projects SET git_ref = ?, github_id = coalesce(?, github_id) WHERE id = ?",
            )
            .bind(git_ref)
            .bind(github_id)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
            (ProjectId(Uuid::parse_str(&id).map_err(corrupted)?), false)
        } else {
            let id = Uuid::new_v4();
            sqlx::query(
                "INSERT INTO projects (id, source_json, git_ref, github_id, created_at)
                 VALUES (?, ?, ?, ?, ?)",
            )
            .bind(id.to_string())
            .bind(&source_json)
            .bind(git_ref)
            .bind(github_id)
            .bind(now())
            .execute(&mut *tx)
            .await?;
            (ProjectId(id), true)
        };
        tx.commit().await?;
        Ok(result)
    }

    /// Lit un projet.
    ///
    /// # Errors
    /// Erreur de base de données ou donnée persistée invalide.
    pub async fn project(&self, id: ProjectId) -> Result<Option<ProjectRecord>, StorageError> {
        let row = sqlx::query("SELECT source_json, git_ref, github_id FROM projects WHERE id = ?")
            .bind(id.0.to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.map(|row| {
            let source: String = row.try_get(0)?;
            let git_ref: Option<String> = row.try_get(1)?;
            let github_id: Option<i64> = row.try_get(2)?;
            Ok(ProjectRecord {
                id,
                source: serde_json::from_str(&source).map_err(corrupted)?,
                git_ref: git_ref
                    .map(GitRef::try_from)
                    .transpose()
                    .map_err(corrupted)?,
                github_id: github_id
                    .map(u64::try_from)
                    .transpose()
                    .map_err(corrupted)?,
            })
        })
        .transpose()
    }

    /// Associe à une version le manifeste de son instantané (idempotent : le premier est gardé,
    /// un manifeste est déterministe pour un SHA donné).
    ///
    /// # Errors
    /// [`StorageError::NotFound`] si la version est inconnue, erreurs d'E/S ou de base.
    pub async fn attach_snapshot(
        &self,
        version: VersionId,
        manifest: &[u8],
    ) -> Result<ArtifactRef, StorageError> {
        let _guard = self.artifact_lock.lock().await;
        let mut tx = self.write_tx().await?;
        let known: Option<i64> = sqlx::query_scalar("SELECT 1 FROM versions WHERE id = ?")
            .bind(version.0)
            .fetch_optional(&mut *tx)
            .await?;
        if known.is_none() {
            return Err(StorageError::NotFound("version".to_owned()));
        }
        let digest = self.write_artifact(&mut tx, manifest).await?;
        sqlx::query(
            "INSERT INTO version_snapshots (version_id, manifest_sha256, created_at) VALUES (?, ?, ?)
             ON CONFLICT DO NOTHING",
        )
        .bind(version.0)
        .bind(digest.as_str())
        .bind(now())
        .execute(&mut *tx)
        .await?;
        let kept: String = sqlx::query_scalar(
            "SELECT manifest_sha256 FROM version_snapshots WHERE version_id = ?",
        )
        .bind(version.0)
        .fetch_one(&mut *tx)
        .await?;
        // Manifeste différent déjà enregistré : celui qui vient d'être écrit ne sert à rien.
        let removed = if kept == digest.as_str() {
            Vec::new()
        } else {
            collect_unreferenced(&mut tx, [digest.as_str().to_owned()]).await?
        };
        tx.commit().await?;
        for d in &removed {
            self.artifacts.remove(d)?;
        }
        artifact_ref(kept)
    }

    /// Version (projet, SHA) et empreinte du manifeste de son instantané, si les deux existent.
    ///
    /// # Errors
    /// Erreur de base de données.
    pub async fn version_snapshot(
        &self,
        project: ProjectId,
        sha: &CommitSha,
    ) -> Result<Option<(VersionId, ArtifactRef)>, StorageError> {
        let row = sqlx::query(
            "SELECT v.id, s.manifest_sha256 FROM versions v
             JOIN version_snapshots s ON s.version_id = v.id
             WHERE v.project_id = ? AND v.commit_sha = ?",
        )
        .bind(project.0.to_string())
        .bind(sha.as_str())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| Ok((VersionId(row.try_get(0)?), artifact_ref(row.try_get(1)?)?)))
            .transpose()
    }

    /// Enregistre un document pour une version : lot d'un seul document, voir [`Self::put_documents`].
    ///
    /// # Errors
    /// [`StorageError::AlreadyExists`] pour un document validé, erreurs d'E/S ou de base.
    pub async fn put_document(
        &self,
        version: VersionId,
        path: &RelativeDocPath,
        kind: DocumentKind,
        provenance: Provenance,
        content: &[u8],
    ) -> Result<ReceiptStatus, StorageError> {
        let statuses = self
            .put_documents(
                version,
                &[NewDocument {
                    path,
                    kind,
                    provenance,
                    content,
                }],
            )
            .await?;
        statuses
            .into_iter()
            .next()
            .ok_or_else(|| StorageError::Corrupted("lot vide".to_owned()))
    }

    /// Enregistre un lot de documents pour une version, dans une seule transaction : le lot est
    /// accepté en entier ou pas du tout. Rejouer la même soumission est sans effet (`Unchanged`) ;
    /// un contenu ou une provenance différents remplacent le précédent, sauf un document validé
    /// par l'utilisateur, que seul l'utilisateur peut modifier. En cas d'erreur, rien n'est
    /// enregistré ; les objets déjà écrits sur disque sont des orphelins balayés à l'ouverture.
    ///
    /// # Errors
    /// [`StorageError::AlreadyExists`] si un document du lot modifierait un document validé,
    /// erreurs d'E/S ou de base.
    pub async fn put_documents(
        &self,
        version: VersionId,
        documents: &[NewDocument<'_>],
    ) -> Result<Vec<ReceiptStatus>, StorageError> {
        let _guard = self.artifact_lock.lock().await;
        let mut tx = self.write_tx().await?;
        let mut statuses = Vec::with_capacity(documents.len());
        let mut replaced = Vec::new();
        for doc in documents {
            let kind = enum_str(&doc.kind)?;
            let provenance_str = enum_str(&doc.provenance)?;
            let path = doc.path.as_str();
            let digest = self.write_artifact(&mut tx, doc.content).await?;
            let existing = sqlx::query(
                "SELECT sha256, provenance, kind FROM documents WHERE version_id = ? AND path = ?",
            )
            .bind(version.0)
            .bind(path)
            .fetch_optional(&mut *tx)
            .await?;
            let at = now();
            let status = match existing {
                None => {
                    sqlx::query(
                        "INSERT INTO documents
                         (version_id, path, kind, provenance, sha256, received_at, updated_at)
                         VALUES (?, ?, ?, ?, ?, ?, ?)",
                    )
                    .bind(version.0)
                    .bind(path)
                    .bind(&kind)
                    .bind(&provenance_str)
                    .bind(digest.as_str())
                    .bind(at)
                    .bind(at)
                    .execute(&mut *tx)
                    .await?;
                    ReceiptStatus::Created
                }
                Some(row) => {
                    let old_sha: String = row.try_get(0)?;
                    let old_provenance: String = row.try_get(1)?;
                    let old_kind: String = row.try_get(2)?;
                    if old_sha == digest.as_str()
                        && old_provenance == provenance_str
                        && old_kind == kind
                    {
                        ReceiptStatus::Unchanged
                    } else if enum_parse::<Provenance>(old_provenance)? == Provenance::Validated {
                        // Abandon de la transaction : aucun document du lot n'est enregistré.
                        return Err(StorageError::AlreadyExists(format!(
                            "document valide {path}"
                        )));
                    } else {
                        sqlx::query(
                            "UPDATE documents SET kind = ?, provenance = ?, sha256 = ?, updated_at = ?
                             WHERE version_id = ? AND path = ?",
                        )
                        .bind(&kind)
                        .bind(&provenance_str)
                        .bind(digest.as_str())
                        .bind(at)
                        .bind(version.0)
                        .bind(path)
                        .execute(&mut *tx)
                        .await?;
                        replaced.push(old_sha);
                        ReceiptStatus::Replaced
                    }
                }
            };
            statuses.push(status);
        }
        let removed = collect_unreferenced(&mut tx, replaced).await?;
        tx.commit().await?;
        for d in &removed {
            self.artifacts.remove(d)?;
        }
        Ok(statuses)
    }

    /// Documents reçus pour une version, triés par chemin.
    ///
    /// # Errors
    /// Erreur de base de données ou donnée persistée invalide.
    pub async fn documents(&self, version: VersionId) -> Result<Vec<DocumentRecord>, StorageError> {
        let rows = sqlx::query(
            "SELECT path, kind, provenance, sha256 FROM documents WHERE version_id = ? ORDER BY path",
        )
        .bind(version.0)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                Ok(DocumentRecord {
                    path: RelativeDocPath::try_from(row.try_get::<String, _>(0)?)
                        .map_err(corrupted)?,
                    kind: enum_parse(row.try_get(1)?)?,
                    provenance: enum_parse(row.try_get(2)?)?,
                    sha256: artifact_ref(row.try_get(3)?)?,
                })
            })
            .collect()
    }

    /// Natures et provenances des documents reçus pour une version.
    ///
    /// # Errors
    /// Erreur de base de données ou donnée persistée invalide.
    pub async fn document_summary(
        &self,
        version: VersionId,
    ) -> Result<Vec<(DocumentKind, Provenance)>, StorageError> {
        let rows = sqlx::query(
            "SELECT kind, provenance FROM documents WHERE version_id = ? ORDER BY path",
        )
        .bind(version.0)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| Ok((enum_parse(row.try_get(0)?)?, enum_parse(row.try_get(1)?)?)))
            .collect()
    }
}
