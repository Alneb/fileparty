# Thumbnails and audio

Thumbnails are made when somebody first looks at a folder, and are kept in `hist`.

| files | made with |
|---|---|
| JPEG, PNG, GIF, WebP, BMP, TIFF, JPEG XL, SVG and more | built in |
| camera RAW | built in |
| HEIC, AVIF, JPEG 2000, video | ffmpeg |
| music | the cover, else a spectrogram; ffmpeg |
| PDF | `pdftoppm` |
| comics (`.cbz`) | the first page |
| office documents | the preview inside the file, or a [converter](#office-documents) |

The outside programs run in a sandbox without network and without access to other files. The log
says at start what is available.

A folder shows its `folder.jpg` or `cover.jpg`, else its first picture. Without either, it shows
the first of these that has a thumbnail:

1. another kind of picture (camera RAW, HEIC, AVIF, JPEG 2000, SVG);
2. a video;
3. a song's cover (never its spectrogram);
4. a PDF, comic or office file.

Two files of each kind are tried, by name. Hidden files are not used, nor files the visitor may
not open, nor what is in subfolders. What a file did not give is remembered in `hist`, so
looking again costs a listing; a new, changed or removed file counts at once.

## Options

| global | folder flag | default | |
|---|---|---|---|
| `no-thumb` | `dthumb` | | no thumbnails |
| `no-vthumb` | `dvthumb` | | none for video |
| | `dithumb` | | none for pictures, PDF and office files |
| `th-size` | `thsize` | `320x256` | size |
| `th-qv` | `th_qv` | `40` | quality, 10 to 90 |
| `th-crop`, `th-no-crop` | `crop` | crop | fill the tile, or show the whole picture |
| `th-spec-p` | `th_spec_p` | `1` | music: `0` cover only, `1` cover or spectrogram, `2` spectrogram |
| `th-pregen` | `th_pregen` | none | make them ahead of time: `w` WebP, `wf` WebP uncropped, `w3` for sharp screens |
| `th-covers` | | | names of folder pictures |
| `th-mt` | | half the cores, at most 4 | threads. Each may need up to 1 GB for a very large picture |
| `th-maxage`, `th-clean` | | 7 days, 12 hours | delete thumbnails nobody used for this long, and how often to look (seconds) |

## Office documents

To draw the first page of documents without a preview, set these environment variables:

| variable | |
|---|---|
| `EO_CONVERTER` | the address of an OnlyOffice-type document server |
| `EO_JWT_SECRET` | its JWT secret |
| `EO_CALLBACK` | how that server reaches fileparty; default `wopi-api` |

## Audio

The player converts music the browser cannot play, or that you ask to be smaller in the settings.

| option | default | |
|---|---|---|
| `q-opus` | `128` | kbit/s, `0` turns Opus off |
| `q-mp3` | `q2` | `q0` (best) to `q9`, or a bitrate such as `192k` |
| `allow-flac`, `allow-wav` | off | offer lossless conversion |
| `no-acode` | off | no conversion at all |
| `ac-maxage` | one day | keep converted files this long (seconds) |
