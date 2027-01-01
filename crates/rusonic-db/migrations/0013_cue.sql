-- Pistas virtuales de cue sheets: container = archivo físico (#NN), start_ms = offset del INDEX 01.
ALTER TABLE media_file ADD COLUMN container TEXT;
ALTER TABLE media_file ADD COLUMN start_ms INTEGER;