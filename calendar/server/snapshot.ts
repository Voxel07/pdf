// Run VACUUM in a separate Bun process so backups do not block the HTTP event loop.
import { Database } from 'bun:sqlite';

export function snapshotDatabase(source: string, destination: string) {
  const db = new Database(source, { strict: true });
  try {
    db.exec('PRAGMA busy_timeout = 5000');
    db.query('VACUUM INTO ?').run(destination);
  } finally { db.close(); }
  scrubSnapshot(destination);
}

export function scrubSnapshot(destination: string) {
  const copy = new Database(destination, { strict: true });
  try {
    copy.exec(`DELETE FROM ui_sessions; DELETE FROM oidc_logins;
      DELETE FROM calendar_api_tokens; DELETE FROM calendar_feed_tokens; VACUUM;`);
  } finally { copy.close(); }
}

if (import.meta.main) snapshotDatabase(process.argv[2]!, process.argv[3]!);
