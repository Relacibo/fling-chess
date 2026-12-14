-- The blind test is not a property of the invite: the same token is valid for
-- both variants, only the `test=blind` parameter picks one. Nothing to store —
-- the admin page hands out both links, and the upload's protocol
-- (`guided-v3`/`blind-v1`) says which test was actually thrown.

ALTER TABLE measure_invites DROP COLUMN blind;
