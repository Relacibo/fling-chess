-- The blind test: an invite whose link opens the measure page without any
-- feedback (`?invite=<token>&test=blind`).
--
-- The flag only shapes the link. The upload is a normal one, and its protocol
-- ('blind-v1' instead of 'guided-v3') is what tells the two kinds apart in the
-- results list — no second column needed there.

ALTER TABLE measure_invites ADD COLUMN blind boolean NOT NULL DEFAULT false;
