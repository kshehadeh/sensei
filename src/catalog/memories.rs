use super::Catalog;
use anyhow::{Context, Result, ensure};
use chrono::Utc;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct MemoryVersion {
    pub id: i64,
    pub revision: i64,
}

#[derive(Serialize, schemars::JsonSchema)]
pub(crate) struct MemoryHit {
    pub id: i64,
    pub revision: i64,
    pub text: String,
    pub scope: Option<String>,
    pub updated_at: String,
    pub score: f32,
}

impl Catalog {
    pub(crate) fn add_memory(
        &self,
        text: &str,
        scope: Option<&str>,
        model: &str,
        embedding: &[f32],
    ) -> Result<MemoryVersion> {
        let now = Utc::now().to_rfc3339();
        let transaction = self.0.unchecked_transaction()?;
        let version = transaction.query_row(
            "INSERT INTO memory_entries (text, scope, created_at, updated_at, embedding_model, embedding)
             VALUES (?1, ?2, ?3, ?3, ?4, ?5) RETURNING id, revision",
            params![text, scope, now, model, encode_embedding(embedding)],
            read_version,
        )?;
        transaction.commit()?;
        Ok(version)
    }

    pub(crate) fn update_memory(
        &self,
        id: i64,
        revision: i64,
        text: &str,
        model: &str,
        embedding: &[f32],
    ) -> Result<MemoryVersion> {
        let transaction = self.0.unchecked_transaction()?;
        let version = transaction
            .query_row(
                "UPDATE memory_entries
                 SET text = ?3, embedding_model = ?4, embedding = ?5,
                     revision = revision + 1, updated_at = ?6
                 WHERE id = ?1 AND revision = ?2 RETURNING id, revision",
                params![
                    id,
                    revision,
                    text,
                    model,
                    encode_embedding(embedding),
                    Utc::now().to_rfc3339()
                ],
                read_version,
            )
            .optional()?
            .context("Memory was changed or deleted; search again before retrying")?;
        transaction.commit()?;
        Ok(version)
    }

    pub(crate) fn delete_memory(&self, id: i64, revision: i64) -> Result<()> {
        let deleted = self.0.execute(
            "DELETE FROM memory_entries WHERE id = ?1 AND revision = ?2",
            params![id, revision],
        )?;
        ensure!(
            deleted == 1,
            "Memory was changed or deleted; search again before retrying"
        );
        Ok(())
    }

    pub(crate) fn search_memories(
        &self,
        scope: Option<&str>,
        model: &str,
        query: &[f32],
        limit: usize,
    ) -> Result<Vec<MemoryHit>> {
        // Keep ranking and text lookup on the same read snapshot.
        let transaction = self.0.unchecked_transaction()?;
        let mut ranked = Vec::new();
        {
            let mut candidates = transaction.prepare(
                "SELECT id, embedding FROM memory_entries
                 WHERE embedding_model = ?1 AND scope IS NULL
                 UNION ALL
                 SELECT id, embedding FROM memory_entries
                 WHERE embedding_model = ?1 AND scope = ?2",
            )?;
            let mut rows = candidates.query(params![model, scope])?;
            while let Some(row) = rows.next()? {
                let id = row.get::<_, i64>(0)?;
                let bytes = row.get_ref(1)?.as_blob()?;
                ensure!(
                    bytes.len() == std::mem::size_of_val(query),
                    "Invalid stored embedding for memory {id}"
                );
                // Both vectors are unit length, so their dot product is cosine similarity.
                let score: f32 = query
                    .iter()
                    .zip(bytes.as_chunks::<4>().0)
                    .map(|(q, bytes)| q * f32::from_le_bytes(*bytes))
                    .sum();
                ensure!(
                    score.is_finite(),
                    "Invalid stored embedding for memory {id}"
                );
                ranked.push((id, score.clamp(-1.0, 1.0)));
            }
        }
        ranked.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        let mut memory = transaction.prepare(
            "SELECT revision, text, scope, updated_at FROM memory_entries WHERE id = ?1",
        )?;
        ranked
            .into_iter()
            .take(limit)
            .map(|(id, score)| {
                Ok(memory.query_row([id], |row| {
                    Ok(MemoryHit {
                        id,
                        revision: row.get(0)?,
                        text: row.get(1)?,
                        scope: row.get(2)?,
                        updated_at: row.get(3)?,
                        score,
                    })
                })?)
            })
            .collect()
    }
}

fn read_version(row: &rusqlite::Row<'_>) -> rusqlite::Result<MemoryVersion> {
    Ok(MemoryVersion {
        id: row.get(0)?,
        revision: row.get(1)?,
    })
}

fn encode_embedding(embedding: &[f32]) -> Vec<u8> {
    embedding
        .iter()
        .flat_map(|value| value.to_le_bytes())
        .collect()
}
