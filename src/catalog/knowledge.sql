CREATE TABLE IF NOT EXISTS knowledge_jobs(
 id INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT, conn TEXT, generation INTEGER DEFAULT 1,
 due INTEGER DEFAULT 0, lease INTEGER DEFAULT 0, failures INTEGER DEFAULT 0,
 synced INTEGER DEFAULT 0, model TEXT DEFAULT '', UNIQUE(kind,conn));
CREATE TABLE IF NOT EXISTS knowledge_sources(
 id INTEGER PRIMARY KEY, job INTEGER REFERENCES knowledge_jobs ON DELETE CASCADE,
 item TEXT, stamp TEXT, UNIQUE(job,item));
CREATE TABLE IF NOT EXISTS knowledge_chunks(
 source INTEGER REFERENCES knowledge_sources ON DELETE CASCADE, pos INTEGER, digest BLOB,
 vector BLOB, title TEXT, body TEXT, start REAL, end REAL, PRIMARY KEY(source,pos));
CREATE TRIGGER IF NOT EXISTS knowledge_record AFTER UPDATE OF transcript_note_id,name ON record_recordings BEGIN
 UPDATE knowledge_jobs SET generation=generation+1,due=0,lease=0 WHERE kind='transcripts';
 DELETE FROM knowledge_sources WHERE item=CAST(NEW.id AS TEXT) AND job IN (SELECT id FROM knowledge_jobs WHERE kind='transcripts');
END;
CREATE TRIGGER IF NOT EXISTS knowledge_delete AFTER DELETE ON record_recordings BEGIN
 DELETE FROM knowledge_sources WHERE item=CAST(OLD.id AS TEXT) AND job IN (SELECT id FROM knowledge_jobs WHERE kind='transcripts');
 UPDATE knowledge_jobs SET generation=generation+1,due=0,lease=0 WHERE kind='transcripts';
END;
PRAGMA user_version=7;
