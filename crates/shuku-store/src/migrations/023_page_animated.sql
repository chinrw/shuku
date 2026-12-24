-- Per-page animated bitmap (LSB-first bitset, NULL when all pages are static).
-- Preserves the existing postcard `pages` BLOB wire format so large libraries
-- upgrade in O(1) without rewriting `page_list`.
ALTER TABLE page_list ADD COLUMN animated BLOB;
