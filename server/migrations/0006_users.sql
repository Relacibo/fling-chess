-- Player accounts with one or more OAuth connections (GitHub, Lichess).
--
-- A `user` session now names the account (`sub = "u:<id>"`), not the provider
-- identity: linking another provider keeps the same `sub`, so seats, rooms and
-- the rest of the game see one person. `users.deleted_at` is a soft delete: the
-- row stays for reference, all connections and therefore every login path are
-- removed. A connection of one provider exists at most once per account, and
-- one provider identity belongs to exactly one account.
CREATE TABLE users (
  id         bigserial PRIMARY KEY,
  -- Display name from the last login / remaining connection; no uniqueness.
  login      text   NOT NULL,
  created_at bigint NOT NULL,
  deleted_at bigint
);

CREATE TABLE user_connections (
  id          bigserial PRIMARY KEY,
  user_id     bigint    NOT NULL REFERENCES users (id) ON DELETE CASCADE,
  provider    text      NOT NULL CHECK (provider IN ('github', 'lichess')),
  -- GitHub: numeric id as text; Lichess: the stable Lichess user id.
  provider_id text      NOT NULL,
  login       text      NOT NULL,
  created_at  bigint    NOT NULL,
  UNIQUE (provider, provider_id),
  UNIQUE (user_id, provider)
);

CREATE INDEX user_connections_user_id_idx ON user_connections (user_id);
-- deleted accounts are hidden from the account lookups
CREATE INDEX users_active_idx ON users (id) WHERE deleted_at IS NULL;
