-- API keys for the admin backend and the MCP endpoint.
--
-- A key belongs to a GitHub id, not to an `admins` row: bootstrap admins
-- (`ADMIN_GITHUB_IDS`) have no row there either. The rights are checked again
-- on every use (`Admin::is_admin`), so removing an admin kills their keys at
-- once — the same way the admin pages re-check them on every request.
--
-- The token itself is never stored: only its SHA-256 as hex and the first
-- characters, which is enough to tell two keys apart in the list. `flc_` is the
-- prefix of every key, so a leaked one is easy to grep for.

CREATE TABLE admin_keys (
  id           bigserial PRIMARY KEY,
  github_id    bigint    NOT NULL,
  -- login at creation time, only for the "wer war das" column
  login        text,
  name         text      NOT NULL,
  key_hash     text      NOT NULL UNIQUE,
  prefix       text      NOT NULL,
  created_at   bigint    NOT NULL,
  last_used_at bigint,
  revoked_at   bigint
);

-- the list groups by owner; lookups happen by hash only
CREATE INDEX admin_keys_github_id_idx ON admin_keys (github_id);
