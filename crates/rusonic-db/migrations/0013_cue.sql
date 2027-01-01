-- Pistas virtuales de cue sheets: physical_path = archivo físico (#NN), start_ms = offset del INDEX 01.
ALTER TABLE media_file ADD COLUMN physical_path TEXT;
ALTER TABLE media_file ADD COLUMN start_ms INTEGER;