use super::Catalog;
use crate::{mcp, notes, secrets};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, params};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{HashMap, HashSet},
    time::Duration,
};

#[derive(Debug, clap::Subcommand)]
pub enum Command {
    /// Show source state and indexed counts
    Status,
    /// Make a source searchable and queue a backfill
    Enable(Target),
    /// Stop indexing and erase the derived index
    Disable(Target),
    /// Reconcile matching enabled sources now
    Sync(Filter),
    /// Erase and regenerate matching indexes
    Rebuild(Filter),
    /// Set the automatic sync interval or use manual sync
    Configure {
        #[arg(long,conflicts_with="manual",value_parser=["5m","15m","30m","60m"])]
        interval: Option<String>,
        #[arg(long)]
        manual: bool,
    },
}
#[derive(Debug, clap::Args)]
pub struct Target {
    pub source: String,
    #[arg(long)]
    pub connection: Option<String>,
}
#[derive(Debug, clap::Args, Default)]
pub struct Filter {
    pub source: Option<String>,
    #[arg(long)]
    pub connection: Option<String>,
}
#[derive(Clone, Default)]
pub struct Row {
    pub kind: String,
    pub conn: String,
    pub id: i64,
    pub state: String,
    pub items: i64,
    pub chunks: i64,
    pub synced: i64,
}
impl Row {
    pub fn label(&self) -> String {
        format!("{} {}", self.kind, self.conn)
    }
}
pub fn interval(c: &Catalog) -> Result<i64> {
    Ok(c.preferences("knowledge")?
        .get("minutes")
        .and_then(|n| n.parse().ok())
        .unwrap_or(15))
}
pub fn configure(c: &Catalog, m: i64) -> Result<()> {
    ensure!(matches!(m, 0 | 5 | 15 | 30 | 60), "Invalid interval");
    c.0.execute(
        "INSERT OR REPLACE INTO config_preferences VALUES ('knowledge','minutes',?)",
        [m.to_string()],
    )?;
    Ok(())
}
pub fn rows(c: &Catalog) -> Result<Vec<Row>> {
    let mut s=c.0.prepare("WITH targets(kind,conn) AS (SELECT 'transcripts','' UNION ALL SELECT kind,id FROM config_connections WHERE kind IN ('notes','secrets'))
SELECT kind,conn,coalesce(j.id,0),CASE WHEN j.id IS NULL THEN 'Disabled' WHEN lease>unixepoch() THEN 'Indexing' WHEN failures>0 THEN 'Needs attention' WHEN due=0 THEN 'Pending' ELSE 'Ready' END,count(distinct s.id),count(k.pos),coalesce(synced,0)
FROM targets LEFT JOIN knowledge_jobs j USING(kind,conn) LEFT JOIN knowledge_sources s ON s.job=j.id LEFT JOIN knowledge_chunks k ON k.source=s.id GROUP BY kind,conn ORDER BY kind='transcripts' DESC,kind,conn")?;
    Ok(s.query_map([], |r| {
        Ok(Row {
            kind: r.get(0)?,
            conn: r.get(1)?,
            id: r.get(2)?,
            state: r.get(3)?,
            items: r.get(4)?,
            chunks: r.get(5)?,
            synced: r.get(6)?,
        })
    })?
    .collect::<rusqlite::Result<_>>()?)
}
pub fn toggle(c: &Catalog, r: &Row) -> Result<()> {
    if r.id == 0 {
        ensure!(c.0.execute("INSERT INTO knowledge_jobs(kind,conn) SELECT ?1,?2 WHERE (?1='transcripts' AND ?2='') OR EXISTS(SELECT 1 FROM config_connections WHERE kind=?1 AND id=?2)",params![r.kind,r.conn])?==1,"Missing source");
    } else {
        c.0.execute("DELETE FROM knowledge_jobs WHERE id=?", [r.id])?;
    }
    Ok(())
}
pub fn queue(c: &Catalog, id: i64, rebuild: bool) -> Result<()> {
    let t = c.0.unchecked_transaction()?;
    t.execute(
        "UPDATE knowledge_jobs SET generation=generation+1,lease=0,due=0,failures=0 WHERE id=?",
        [id],
    )?;
    if rebuild {
        t.execute("DELETE FROM knowledge_sources WHERE job=?", [id])?;
    }
    t.commit()?;
    Ok(())
}
impl Command {
    pub fn run(self) -> Result<()> {
        let c = Catalog::open_default()?;
        match self {
            Self::Status => {
                println!("Sync interval {} minutes (0 means manual)", interval(&c)?);
                for r in rows(&c)? {
                    println!(
                        "{}  {}  {} items  {} passages  last sync {}",
                        r.label(),
                        r.state,
                        r.items,
                        r.chunks,
                        if r.synced == 0 {
                            "never".into()
                        } else {
                            chrono::DateTime::from_timestamp(r.synced, 0)
                                .context("Invalid sync time")?
                                .to_rfc3339()
                        }
                    );
                }
            }
            Self::Configure { manual, interval } => configure(
                &c,
                if manual {
                    0
                } else {
                    interval
                        .context("Choose --interval or --manual")?
                        .trim_end_matches('m')
                        .parse()?
                },
            )?,
            Self::Enable(ref a) | Self::Disable(ref a) => {
                let r = rows(&c)?
                    .into_iter()
                    .find(|r| r.kind == a.source && r.conn == a.connection.as_deref().unwrap_or(""))
                    .context("Unknown source or missing --connection")?;
                if (r.id == 0) == matches!(self, Self::Enable(_)) {
                    toggle(&c, &r)?;
                }
            }
            Self::Sync(ref f) | Self::Rebuild(ref f) => {
                let mut embed = mcp::local_embedder();
                let mut ok = true;
                let mut found = false;
                for r in rows(&c)?.into_iter().filter(|r| {
                    r.id != 0
                        && f.source.as_ref().is_none_or(|s| s == &r.kind)
                        && f.connection.as_ref().is_none_or(|s| s == &r.conn)
                }) {
                    found = true;
                    queue(&c, r.id, matches!(self, Self::Rebuild(_)))?;
                    ok &= work(&c, &r, &mut embed).is_ok();
                }
                ensure!(found, "No matching enabled sources");
                ensure!(
                    ok,
                    "Sync incomplete. Check provider access and local model availability"
                );
            }
        }
        Ok(())
    }
}
pub(crate) fn changed(key: &str, value: &str, item: Option<&str>) {
    if cfg!(test) {
        return;
    }
    let _ = invalidate(key, value, item);
}
fn invalidate(key: &str, value: &str, item: Option<&str>) -> Result<()> {
    let c = Catalog::open_default()?;
    let t = c.0.unchecked_transaction()?;
    let jobs:Vec<i64>=t.prepare("SELECT j.id FROM knowledge_jobs j JOIN config_connection_settings s ON s.kind=j.kind AND s.id=j.conn WHERE s.key=? AND s.value=?")?.query_map(params![key,value],|v|v.get(0))?.collect::<rusqlite::Result<_>>()?;
    for id in jobs {
        t.execute(
            "UPDATE knowledge_jobs SET generation=generation+1,lease=0,due=0,failures=0 WHERE id=?",
            [id],
        )?;
        t.execute(
            "UPDATE knowledge_sources SET stamp='' WHERE job=? AND item=?",
            params![id, item],
        )?;
    }
    t.commit()?;
    Ok(())
}
pub fn start() {
    std::thread::spawn(|| {
        let mut embed = mcp::local_embedder();
        let Ok(c) = Catalog::open_default() else {
            return;
        };
        if interval(&c).is_ok_and(|m| m > 0) {
            let _=c.0.execute("UPDATE knowledge_jobs SET due=0 WHERE lease<=unixepoch() AND failures=0 AND synced<unixepoch()-60",[]);
        }
        loop {
            if let Ok(list) = rows(&c) {
                for r in list.iter().filter(|r| r.id != 0) {
                    let _ = work(&c, r, &mut embed);
                }
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });
}
fn work(c: &Catalog, r: &Row, embed: &mut mcp::Embed) -> Result<()> {
    let model = format!("{}:chunks1", mcp::MODEL_ID);
    // A lease recovers interrupted scans. A generation change fences out
    // stale work after explicit refreshes, deletes and concurrent writes.
    let generation: Option<i64> =
        c.0.query_row(
            "UPDATE knowledge_jobs SET lease=unixepoch()+1800,generation=generation+1
         WHERE id=?1 AND lease<=unixepoch() AND
         (due=0 OR (failures>0 AND due<=unixepoch()) OR
         (failures=0 AND (model<>?2 OR (?3>0 AND synced+?3*60<=unixepoch()))))
         RETURNING generation",
            params![r.id, model, interval(c)?],
            |v| v.get(0),
        )
        .optional()?;
    let Some(g) = generation else { return Ok(()) };
    if sync(c, r, g, embed).is_err() {
        c.0.execute("UPDATE knowledge_jobs SET lease=0,failures=failures+1,due=unixepoch()+min(3600,60<<min(failures,6)) WHERE id=? AND generation=?",params![r.id,g])?;
        anyhow::bail!("Index unavailable")
    }
    c.0.execute("UPDATE knowledge_jobs SET synced=unixepoch(),due=1,lease=0,failures=0,model=? WHERE id=? AND generation=?",params![model,r.id,g])?;
    Ok(())
}
fn notes_provider(c: &Catalog, conn: &str) -> Result<Box<dyn notes::provider::Provider>> {
    let a = c
        .read_connections("notes")?
        .connections
        .remove(conn)
        .context("Missing connection")?;
    notes::open(
        &notes::config::Connection {
            provider: a.provider,
            settings: a.settings,
        },
        Default::default(),
    )
}
#[derive(Default)]
struct Part {
    body: String,
    start: Option<f64>,
    end: Option<f64>,
}
fn parts(lines: impl Iterator<Item = Part>) -> Vec<Part> {
    let mut out = vec![];
    let mut p = Part::default();
    for line in lines {
        let mut rest = line.body.trim();
        while !rest.is_empty() {
            if !p.body.is_empty() && p.body.len() + rest.len() > 1350 {
                out.push(std::mem::take(&mut p));
            }
            let mut n = rest.len().min(1350);
            while !rest.is_char_boundary(n) {
                n -= 1;
            }
            if n < rest.len() {
                n = rest[..n]
                    .rfind(char::is_whitespace)
                    .filter(|n| *n > 600)
                    .unwrap_or(n);
            }
            if p.body.is_empty() {
                p.start = line.start;
            } else {
                p.body.push('\n');
            }
            p.end = line.end;
            p.body.push_str(&rest[..n]);
            rest = rest[n..].trim_start();
        }
    }
    if !p.body.is_empty() {
        out.push(p);
    }
    // Retain context at passage boundaries. Keep transcript offsets tied to
    // the first complete segment in the passage.
    for i in (1..out.len()).rev() {
        let (before, after) = out.split_at_mut(i);
        let prev = &before[i - 1];
        if prev.start.is_none() {
            let offset = prev
                .body
                .char_indices()
                .rev()
                .nth(199)
                .map_or(0, |(n, _)| n);
            after[0]
                .body
                .insert_str(0, &format!("{}\n", &prev.body[offset..]));
        }
    }
    out
}
fn note_parts(s: &str) -> Vec<Part> {
    if s.trim().is_empty() {
        return vec![Part::default()];
    }
    parts(s.lines().map(|l| Part {
        body: l.into(),
        ..Default::default()
    }))
}
fn input(title: &str, p: &Part) -> String {
    format!("{}\n{}", title, p.body)
}
fn hash(text: &str) -> Vec<u8> {
    Sha256::digest(format!("{}:chunks1:{text}", mcp::MODEL_ID)).to_vec()
}
// Only listing metadata crosses into the indexing code.
pub(crate) fn vault_metadata(
    provider: &dyn secrets::provider::Provider,
) -> Result<Vec<(String, String, String)>> {
    Ok(provider
        .list_items()?
        .into_iter()
        .map(|a| {
            (
                a.id,
                a.title,
                format!("{} {}", a.category, a.tags.join(" ")),
            )
        })
        .collect())
}
fn sync(c: &Catalog, r: &Row, g: i64, embed: &mut mcp::Embed) -> Result<()> {
    let mut seen = HashSet::new();
    let mut unchanged = HashSet::new();
    let mut put = |id: String, stamp: String, title: String, passages: Vec<Part>| -> Result<()> {
        seen.insert(id.clone());
        let mut old:HashMap<Vec<u8>,Vec<u8>>=c.0.prepare("SELECT digest,vector FROM knowledge_chunks k JOIN knowledge_sources s ON s.id=k.source WHERE job=? AND item=?")?.query_map(params![r.id,id],|v|Ok((v.get(0)?,v.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
        let mut data = vec![];
        for p in passages {
            let text = input(&title, &p);
            let digest = hash(&text);
            let vector = match old.remove(&digest) {
                Some(v) => v,
                None => mcp::normalize(embed(&text)?)?
                    .iter()
                    .flat_map(|x| x.to_le_bytes())
                    .collect(),
            };
            data.push((p, digest, vector));
        }
        let t = c.0.unchecked_transaction()?;
        ensure!(
            t.execute(
                "UPDATE knowledge_jobs SET lease=unixepoch()+1800 WHERE id=? AND generation=?",
                params![r.id, g]
            )? == 1,
            "Cancelled"
        );
        t.execute(
            "DELETE FROM knowledge_sources WHERE job=? AND item=?",
            params![r.id, id],
        )?;
        t.execute(
            "INSERT INTO knowledge_sources(job,item,stamp) VALUES(?,?,?)",
            params![r.id, id, stamp],
        )?;
        let source = t.last_insert_rowid();
        for (pos, (p, d, v)) in data.into_iter().enumerate() {
            t.execute(
                "INSERT INTO knowledge_chunks VALUES(?,?,?,?,?,?,?,?)",
                params![
                    source,
                    pos,
                    d,
                    v,
                    (r.kind != "notes").then_some(&title),
                    (r.kind == "secrets").then_some(p.body),
                    p.start,
                    p.end
                ],
            )?;
        }
        t.commit()?;
        Ok(())
    };
    match r.kind.as_str() {
        "transcripts" => {
            for rec in c.list()? {
                let seg = c.transcript(rec.id)?;
                if seg.is_empty() {
                    continue;
                }
                put(
                    rec.id.to_string(),
                    String::new(),
                    rec.name.unwrap_or(rec.recorded_at),
                    parts(seg.into_iter().map(|s| Part {
                        body: s.text,
                        start: Some(s.start),
                        end: Some(s.end),
                    })),
                )?;
            }
        }
        "notes" => {
            let provider = notes_provider(c, &r.conn)?;
            for a in provider.list()? {
                let stamp = format!("{:?}", a.updated);
                if a.updated.is_some()
                    && c.0.query_row(
                        "SELECT EXISTS(SELECT 1 FROM knowledge_sources s JOIN knowledge_jobs j
                     ON s.job=j.id WHERE job=? AND item=? AND stamp=? AND model=?)",
                        params![r.id, a.id, stamp, format!("{}:chunks1", mcp::MODEL_ID)],
                        |v| v.get::<_, bool>(0),
                    )?
                {
                    unchanged.insert(a.id);
                    continue;
                }
                let n = provider.read(&a.id)?;
                put(
                    a.id,
                    format!("{:?}", a.updated),
                    n.summary.title,
                    note_parts(&n.markdown),
                )?;
            }
        }
        "secrets" => {
            let a = c
                .read_connections("secrets")?
                .connections
                .remove(&r.conn)
                .context("Missing connection")?;
            let provider = secrets::open(
                &secrets::config::Connection {
                    provider: a.provider,
                    settings: a.settings,
                },
                Default::default(),
            )?;
            for (id, title, body) in vault_metadata(provider.as_ref())? {
                put(
                    id,
                    String::new(),
                    title,
                    vec![Part {
                        body,
                        ..Default::default()
                    }],
                )?;
            }
        }
        _ => anyhow::bail!("Unknown source"),
    }
    let t = c.0.unchecked_transaction()?;
    let ids: Vec<String> = t
        .prepare("SELECT item FROM knowledge_sources WHERE job=?")?
        .query_map([r.id], |v| v.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in ids {
        if !seen.contains(&id) && !unchanged.contains(&id) {
            t.execute("DELETE FROM knowledge_sources WHERE item=? AND job=? AND EXISTS(SELECT 1 FROM knowledge_jobs WHERE id=? AND generation=?)",params![id,r.id,r.id,g])?;
        }
    }
    t.commit()?;
    Ok(())
}
#[derive(Deserialize, JsonSchema)]
pub struct Query {
    pub query: String,
    sources: Option<Vec<String>>,
    connection: Option<String>,
    limit: Option<usize>,
}
#[derive(Serialize, JsonSchema)]
pub struct Results {
    matches: Vec<Hit>,
    partial: bool,
}
#[derive(Serialize, JsonSchema)]
struct Hit {
    source: String,
    connection: String,
    source_id: String,
    title: String,
    excerpt: String,
    start_seconds: Option<f64>,
    end_seconds: Option<f64>,
    score: f32,
}
pub fn search(c: &Catalog, q: Query, v: Vec<f32>) -> Result<Results> {
    let limit = q.limit.unwrap_or(5);
    ensure!((1..=20).contains(&limit), "Limit must be 1 to 20");
    let mut partial = false;
    let mut all = vec![];
    for r in rows(c)? {
        if r.id == 0
            || q.sources.as_ref().is_some_and(|s| !s.contains(&r.kind))
            || q.connection.as_ref().is_some_and(|s| s != &r.conn)
        {
            continue;
        }
        if r.state != "Ready" {
            partial = true;
            if r.kind != "transcripts" {
                continue;
            }
        }
        let mut st=c.0.prepare("SELECT item,pos,title,body,start,end,digest,vector,generation FROM knowledge_chunks k JOIN knowledge_sources s ON s.id=k.source JOIN knowledge_jobs j ON j.id=s.job WHERE job=? AND model=?")?;
        let mut rows = st.query(params![r.id, format!("{}:chunks1", mcp::MODEL_ID)])?;
        while let Some(a) = rows.next()? {
            let bytes: Vec<u8> = a.get(7)?;
            if bytes.len() != 4 * v.len() {
                continue;
            }
            let score = bytes
                .as_chunks::<4>()
                .0
                .iter()
                .zip(&v)
                .map(|(x, y)| f32::from_le_bytes(*x) * y)
                .sum();
            all.push((
                Hit {
                    source: r.kind.clone(),
                    connection: r.conn.clone(),
                    source_id: a.get(0)?,
                    title: a.get::<_, Option<String>>(2)?.unwrap_or_default(),
                    excerpt: a.get::<_, Option<String>>(3)?.unwrap_or_default(),
                    start_seconds: a.get(4)?,
                    end_seconds: a.get(5)?,
                    score,
                },
                a.get::<_, usize>(1)?,
                a.get::<_, Vec<u8>>(6)?,
                r.id,
                a.get::<_, i64>(8)?,
            ));
        }
    }
    all.sort_by(|a, b| b.0.score.total_cmp(&a.0.score));
    let mut matches = vec![];
    let mut seen = HashSet::new();
    for (mut h, pos, digest, id, g) in all {
        if !seen.insert((id, h.source_id.clone())) {
            continue;
        }
        let passages = match h.source.as_str() {
            "notes" => match notes_provider(c, &h.connection).and_then(|p| p.read(&h.source_id)) {
                Ok(n) => {
                    h.title = n.summary.title;
                    note_parts(&n.markdown)
                }
                Err(_) => {
                    partial = true;
                    continue;
                }
            },
            "transcripts" => parts(
                c.transcript(h.source_id.parse()?)?
                    .into_iter()
                    .map(|s| Part {
                        body: s.text,
                        start: Some(s.start),
                        end: Some(s.end),
                    }),
            ),
            _ => vec![Part {
                body: h.excerpt.clone(),
                ..Default::default()
            }],
        };
        let Some(p) = passages
            .get(pos)
            .filter(|p| hash(&input(&h.title, p)) == digest)
        else {
            partial = true;
            c.0.execute(
                "UPDATE knowledge_sources SET stamp='' WHERE job=? AND item=?",
                params![id, h.source_id],
            )?;
            queue(c, id, false)?;
            continue;
        };
        if !c.0.query_row(
            "SELECT EXISTS(SELECT 1 FROM knowledge_jobs WHERE id=? AND generation=?)",
            params![id, g],
            |v| v.get::<_, bool>(0),
        )? {
            partial = true;
            continue;
        }
        h.excerpt = p.body.clone();
        matches.push(h);
        if matches.len() == limit {
            break;
        }
    }
    Ok(Results { matches, partial })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_passages_and_empty_notes() {
        let p = note_parts(&"東京🌎".repeat(500));
        assert!(p.len() > 1);
        assert!(p.iter().all(|p| p.body.contains("東京")));
        assert_eq!(note_parts("").len(), 1);
    }
    #[test]
    fn lifecycle() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let mut c = Catalog::open_for_tests(&tmp.path().join("db"))?;
        configure(&c, 0)?;
        assert_eq!(interval(&c)?, 0);
        toggle(&c, &rows(&c)?[0])?;
        let r = rows(&c)?.remove(0);
        c.0.execute("INSERT INTO record_recordings(path,recorded_at,date_basis,duration,size,status) VALUES('a','today','x',10,100,'ready')",[])?;
        let segment = |s: &str| crate::transcription::Segment {
            start: 1.,
            end: 2.,
            text: s.into(),
        };
        c.save_transcript(1, &[segment("hello")])?;
        let mut embed: mcp::Embed = Box::new(|_| Ok(vec![1.]));
        work(&c, &r, &mut embed)?;
        let find = |c: &Catalog| {
            search(
                c,
                Query {
                    query: "hello".into(),
                    sources: None,
                    connection: None,
                    limit: None,
                },
                vec![1.],
            )
        };
        assert_eq!(find(&c)?.matches[0].start_seconds, Some(1.));
        queue(&c, r.id, false)?;
        let mut fail: mcp::Embed = Box::new(|_| panic!("unchanged"));
        work(&c, &r, &mut fail)?;
        c.save_transcript(1, &[segment("updated")])?;
        assert!(find(&c)?.matches.is_empty());
        work(&c, &r, &mut embed)?;
        assert_eq!(find(&c)?.matches[0].excerpt, "updated");
        c.remove(1)?;
        assert!(find(&c)?.matches.is_empty());
        toggle(&c, &r)?;
        assert_eq!(rows(&c)?[0].id, 0);
        Ok(())
    }
}
