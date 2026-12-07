# Sample name tables

`samples.txt` contains human-readable sample names, one per line:

* first **320** lines — names shared by GTA2 `bil` / `ste` / `wil`;
* last **18** lines — GTA2 `fstyle` menu sounds.

Sample ids are simply positions in the SDT index. The SDT/RAW files
themselves contain no names; in GTA2 the names live in the game's own
tables. These embedded lists are convenience labels for stock banks;
unknown banks fall back to `Sample N`.
