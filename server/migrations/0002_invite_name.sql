-- Measurement invites: no campaign label, no expiry.
--
-- What used to be a "Bezeichnung" plus a deadline is now the id (visible
-- everywhere) and an optional name of the invited person. An invite is good
-- until an admin revokes it, so `expires_at` becomes nullable and new rows
-- leave it NULL. Old rows keep their date (the upload route still honours it);
-- their label was a campaign description, not a person, so it is dropped.
--
-- 0001 is already applied in production and stays untouched.

ALTER TABLE measure_invites RENAME COLUMN label TO name;
ALTER TABLE measure_invites ALTER COLUMN name DROP NOT NULL;
ALTER TABLE measure_invites ALTER COLUMN expires_at DROP NOT NULL;

-- the old labels described a campaign, not the invited person
UPDATE measure_invites SET name = NULL;
