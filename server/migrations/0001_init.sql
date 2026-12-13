-- Admins, measurement invites and uploaded measurements.
--
-- Sessions and room invitations are signed tokens and need no table; this is
-- only what has to survive a restart. All times are unix seconds (`bigint`), so
-- the admin pages keep formatting them with their own `fmt_time`.

-- Who may use /admin. Either a numeric GitHub id (resolved from a login name or
-- bound on the first e-mail login) or an e-mail entry still waiting for that
-- binding — at least one of the two.
CREATE TABLE admins (
  id        bigserial PRIMARY KEY,
  github_id bigint UNIQUE,
  login     text,
  -- stored lowercase: the binding compares addresses case-insensitively
  email     text UNIQUE CHECK (email IS NULL OR email = lower(email)),
  -- GitHub id of the admin who added the entry as text, '0' for
  -- `mint-measure-invite`
  added_by  text    NOT NULL,
  added_at  bigint  NOT NULL,
  CHECK (github_id IS NOT NULL OR email IS NOT NULL)
);

-- One measurement invite as the admin backend knows it. The token itself is not
-- stored: it is re-signed from id, label and expiry.
CREATE TABLE measure_invites (
  id         text PRIMARY KEY,
  label      text   NOT NULL,
  created_by text   NOT NULL,
  created_at bigint NOT NULL,
  expires_at bigint NOT NULL,
  revoked_at bigint
);

-- One finished guided test. `body` is the upload plus its `upload` block.
CREATE TABLE measurements (
  id         bigserial PRIMARY KEY,
  invite_id  text    NOT NULL REFERENCES measure_invites (id),
  created_at bigint  NOT NULL,
  protocol   text,
  name       text,
  size_bytes integer NOT NULL,
  body       jsonb   NOT NULL
);

-- per invite: the upload limit (`count(*)` under `FOR UPDATE` of the invite)
CREATE INDEX measurements_invite_id_idx ON measurements (invite_id);
-- the list is newest first
CREATE INDEX measurements_created_at_idx ON measurements (created_at);
