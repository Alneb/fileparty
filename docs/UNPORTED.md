# Upstream options not ported

What copyparty offers that fileparty does not recognise, measured — not remembered. Generated in
session 015 (2026-12-06) by diffing upstream's own option tables (`__main__.py` argparse groups +
`cfg.py` volflag descriptions, local/upstream-copyparty) against every key fileparty's config
parser matches (`crates/fp-config/src/*.rs`). An unrecognised option is logged at startup as
"unknown option"; nothing fails. 15 names were spot-checked by grep across `crates/` (none
referenced), so the list is real at the option level. Some features exist under fileparty's
own design without the upstream switch (e.g. WebDAV is always on; the UI's grid/themes/sort are
client settings of the embedded app) — those still show up here because the *option* is absent.

The reference deployment's config uses only recognised
options.

## Ported since this list was made (session 015, same night)

| upstream | fileparty | notes |
|---|---|---|
| `e2v` `e2vu` `e2vp` | ported (fp-db verify.rs) | never locks the DB; plus a snapraid-style **`scrub: 8%`** / **`scrub-every: 7d`** (fileparty's own): each run verifies that share of the bytes, least recently verified first (`files.verified`, schema v6) |
| `dedup` `reflink` | upload-time: already reflinks on btrfs (`copy_file_range`); **existing files**: `?dedupe` admin action / panel button — kernel-verified FIDEDUPERANGE, copies stay independent files | `hardlink`, `hardlink-only` and symlink dedup deliberately not ported (edits to one copy would change the other / links break) |
| `zip-who` `no-zip` `zipmaxn` `zipmaxs` `zipmaxt` `zipmaxu` | ported, volflag + global; refused with 403 before any byte | |
| `rand` `nrand` `magic` `chmod-f` `chmod-d` `uid` `gid` | ported | `magic` peeks the first 8 KiB of a nameless PUT (`infer` crate); chmod/chown through the new file's fd |

## The notable gaps (beyond the other protocols: FTP, SFTP, SMB, TFTP, zeroconf/mDNS/SSDP, TLS)

| area | upstream options | what it means for a fileparty admin |
|---|---|---|
| event hooks | `xbu xau xiu xbc xac xbr xar xbd xad xm xban` | no "run a program before/after upload/copy/move/delete/message/ban" |
| Open Graph embeds | `og og-*` | link previews for Discord/Telegram limited to what embeds.rs does |
| RSS / OPDS feeds | `rss rss-*`, `opds` | no feed of a folder, no e-book catalogue |
| hashing knobs | `hash-mt no-hash no-idx re-dhash no-dirsz warksalt` (e2v now ported) | thread count is automatic (disk.rs); salt fixed to upstream's default |
| ui switches | `grid themes sort dothidden lg-* md-* ui-no*` … (52) | the embedded app has its own settings; server-side defaults are not configurable |
| safety extras | `no-html no-script csp-ui csp-dl vague-403 xdev xvol` | partly covered by fileparty's own hardening (docs/SECURITY.md) |
| admin panel | `no-stack stack-who no-reload no-rescan ups-who` | panel actions are admin-only, not individually switchable |

## Full list (machine-generated)

```
UPSTREAM global options: 618   not recognised by fileparty: 490

## FTP options (TCP only) (11)
ftp ftp-banner ftp-i ftp-ipa ftp-nat ftp-no-ow ftp-pr ftp-wt ftp4 ftps ftpv

## IdP / identity provider / user authentication options (23)
ao-h-before-hm ao-have-pw ao-idp-before-pw ao-ipu-wins auth-ord have-idp-hdrs have-ipu-or-ipr idp-chsub idp-cookie idp-db idp-h-key idp-hm-usr idp-login idp-login-t idp-logout idp-store ipr ipu no-ses pw-hdr pw-urlp ses-db ses-len

## OPDS options (2)
opds opds-exts

## RSS options (6)
rss rss-fext rss-fmt-d rss-fmt-t rss-nf rss-sort

## SFTP options (16)
sftp sftp-anon sftp-banner sftp-chattr sftp-fastldr sftp-hostk sftp-hs-n sftp-hs-t sftp-i sftp-ipa sftp-key sftp-key2u sftp-pw sftp4 sftpv sftpvv

## SMB/CIFS options (12)
smb smb-i smb-nwa-1 smb-nwa-2 smb-port smb1 smb6 smba smbv smbvv smbvvv smbw

## SSL/TLS options (8)
cert certkey ciphers http-only https-only ssl-dbg ssl-log ssl-ver

## TFTP options (UDP only) (10)
tftp tftp-i tftp-ipa tftp-lsf tftp-no-fast tftp-nols tftp-pr tftp4 tftpv tftpvv

## TLS certificate generator options (14)
crt-alg crt-back crt-cdays crt-cn crt-cnc crt-cns crt-dir crt-exact crt-nohn crt-noip crt-nolo crt-ns crt-sdays no-crt

## WebDAV options (8)
dav-auth dav-inf dav-mac dav-port dav-rt dav-ua1 p-nodav ua-nodav

## Zeroconf options (4)
mc-hop z-chk z-off z-on

## Zeroconf-SSDP options (5)
zs-off zs-on zsid zsl zsv

## Zeroconf-mDNS options; also see --help-zm (20)
zm-fqdn zm-http zm-https zm-ld zm-lf zm-lh zm-ls zm-mnic zm-msub zm-no-pe zm-noneg zm-nwa-1 zm-off zm-on zm-spam zm4 zm6 zms zmv zmvv

## admin panel options (8)
no-reload no-rescan no-stack no-up-list no-ups-page stack-v stack-who ups-who

## debug options (21)
bak-flips bf-dir bf-log bf-nc cgen deps log-fk log-thrs no-cfg-cmt-warn no-fastboot no-htp no-poll no-scandir no-sendfile rclone-mdns rm-sck sig-thr srch-dbg stack-sig stackmon vc

## event hooks (see --help-hooks) (12)
hook-v xac xad xar xau xban xbc xbd xbr xbu xiu xm

## filesystem options (6)
casechk fsnt iobuf mtab-age mv-retry rm-retry

## general db options (20)
db-act dbd dbpath fika forget-ip hash-mt hist-cow no-dhash no-dirsz no-forget no-hash no-idx re-dhash re-dirsz srch-excl srch-hits srch-icase srch-nfkc srch-time xlink

## general options (20)
chdir env-expand grp license mime mimes name-html name-url reload-sig rmagic site urlform usernames vc-age vc-exit vc-sev vc-url version versionb wintitle

## handlers (see --help-handlers) (3)
hot-handlers on403 on404

## help sections (1)
help-

## logging options (10)
ihead log-badpwd log-badxml log-conn log-htp no-voldump ohead scan-pr-r scan-pr-s scan-st-r

## metadata db options (8)
db-xattr have-db-xattr mtag-mt mtag-to mtag-v mtag-vv no-mtag-ff no-mutagen

## network options (21)
cachectl freebind http-no-tcp http-vary ipa ipar list-ips list-nics ll reuseaddr rp-loc rsp-jtr rsp-slp s-rd-sz s-wr-slp s-wr-sz wr-h-aon wr-h-eps xf-host xf-proto xf-proto-fb

## og / open graph / discord-embed options (14)
og og-desc og-no-head og-s-title og-site og-th og-title og-title-a og-title-i og-title-v og-tpl og-ua tcolor uqe

## opt-outs (19)
keep-qem no-cp no-dav no-db-ip no-del no-fs-abrt no-lifetime no-mv no-pipe no-tarcmp no-zip no-zls smsg ua-nozip zip-who zipmaxn zipmaxs zipmaxt zipmaxu

## qr options (15)
qr qr-bg qr-every qr-fg qr-file qr-pin qr-stderr qr-stdout qr-wait qr-winch qri qrl qrp qrs qrz

## safety options (22)
acam acao-re banmsg cookie-cmax cookie-nmax csp-dl csp-ui early-ban ls no-dot-mv no-dot-ren no-html no-mime no-script th-bwrap unsafe-tools use-bwrap vague-403 vol-nospawn vol-or-crash xdev xvol

## salting options (8)
ah-cli ah-gen dk-salt fk-salt show-ah-salt show-dk-salt show-fk-salt warksalt

## share-url options (1)
shr-v

## shutdown options (3)
exit ign-ebind ign-ebind-all

## tailing options (realtime streaming of a growing file) (5)
tail-cmax tail-fd tail-ka tail-rate tail-tmax

## textfile options (10)
exp exp-lg exp-md md-hist md-nhist md-no-br rw-edit show-hist txt-eol ua-nodoc

## thumbnail options (23)
au-unpk hot-th-extr no-athumb th-convt th-extr-sz th-ff-jpg th-ff-swr th-ffa-add th-ffi-add th-ffv-add th-no-jpg th-no-webp th-pil-add th-poke th-qvx th-r-ffa th-r-raw th-ram-max th-raw-add th-spec-cnv th-vips-add th-vips-jxl th-x3

## ui options (52)
au-vol css-browser ctl-re dlni dothidden du-iwho epilogues ext-th gauto glang grid gsel have-unlistc hsortn html-head-s ih js-browser js-other lg-sba lg-sbf localtime md-sba md-sbf mpmc no-sb-lg no-sb-md notooltips nsort pb-url preadmes prologues qdel rcm readmes see-dots sort textfiles themes txt-max ufavico ui-filesz ui-noacci ui-nocpla ui-noctxb ui-nolbar ui-nombar ui-nonav ui-norepl ui-nosrvi ui-notree ver-iwho ver-who

## upload options (42)
apnd-who blank-wt bup-ck chmod-d chmod-f dedup dotpart gid hardlink hardlink-only magic no-clone no-dupe no-dupe-m no-fpool no-snap nosubtle nrand plain-ip put-ck put-name rand redup redup-dry reflink reg-cap rotf-tz safe-dedup snap-wri sparse turbo u2abort u2j u2ow u2sort u2sz u2ts uid unp-who up-site use-fpool write-uplog

## yolo options (7)
allow-svg-js cookie-lax getmod hack-me-bro no-fnugg unsafe-state wo-up-readme

## volflags not recognised (173 of 213)
aconvt allow_svg_js apnd_who assert_root bup_ck cachectl casechk chmod_d chmod_f convt csp_dl csp_ui d2d d2ds d2t d2ts d2v dathumb davrt db_xattr dbd dbpath dedup dethumb dks dlni dothidden dots e2dsa e2tsr epilogues exp exp_lg exp_md ext_th fat32 forget_ip fsnt gid grid gsel gz hardlink hardlinkonly hist_cow hsortn html_head_s landmark lg_sba lg_sbf magic md_hist md_nhist md_no_br md_sba md_sbf medialinks mte mth mtp mv_retry no_db_ip no_sb_lg no_sb_md noclone nodirsz nodupe nodupem noforget nohtml noidx nomime nopipe norobots noscript nosparse nospawn nosub nrand nsort og og_desc og_no_head og_s_title og_site og_th og_title og_title_a og_title_i og_title_v og_tpl og_ua on403 on404 opds opds_exts pk plainlogues plainreadme pngquant preadmes prologues put_ck put_name rand readmes redup redup_dry reflink rm_retry rmagic robots rotf rotf_tz rotn rss rss_fmt_d rss_fmt_t rss_sort rw_edit safededup sb_lg sb_md show_hist sort sparse srch_excl tail_fd tail_rate tail_tmax tcolor th3x th_qvx txt_eol u2abort u2ow u2ts ufavico ui_noacci ui_nocpla ui_noctxb ui_nolbar ui_nombar ui_nonav ui_norepl ui_nosrvi ui_notree uid unlistcr unlistcw unp_who ups_who wo_up_readme xac xad xar xau xban xbc xbd xbr xbu xdev xiu xlink xm xvol xz zip_who zipmaxn zipmaxs zipmaxt zipmaxu
```

