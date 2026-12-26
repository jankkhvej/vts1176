# GNU Unifont 18.0.02, 74 characters

- `unifont-18.0.02-subset.hex`: symbols that Terminus does not have and that
  terminal programs use. One line for each: code point, colon, 16 rows of 8
  pixels in hexadecimal.
- `OFL-1.1.txt`: licence (SIL Open Font License 1.1). Upstream offers the font
  under this licence or the GNU GPL, version 2 or later, with the font embedding
  exception; this project uses it under the OFL.

Upstream: <https://unifoundry.com/unifont/>, by Roman Czyborra, Paul Hardy and many
others, file `unifont_all-18.0.02.hex.gz` from <https://ftp.gnu.org/gnu/unifont/unifont-18.0.02/>
(sha256 `cc1e389bb3a473f7b0edca4356e5b04db5d96a997140898e35d88a49c5a4f476`).

The lines are unchanged. With the unpacked upstream file, this command prints
nothing if that is so:

```sh
grep -vxFf unifont_all-18.0.02.hex unifont-18.0.02-subset.hex
```

The build adds the characters to the built-in fonts, in the renderer's own format. No other files from
upstream (in particular none of its programs, which are under the GPL) are used.
