# Configuring and automating a deployment

The user's goal (session 007): "trivially configured and automated, secrets in particular with
our nginx conf … autogenerating these tokens and passwords and proper secret handling in the
nginx", without growing the API or the command line. So: **the config holds paths, the files
hold secrets, nginx holds nothing.**

## Secrets in files
```ini
[global]
  hist: /var/lib/fileparty/hist

[accounts]
  admin: file:/run/secrets/fileparty/admin-pw          # from sops-nix / agenix: read
  ed:    file:/var/lib/fileparty/secrets/ed-pw # missing: generated

[tokens]
  ship:
    owner: admin
    perms: rw
    paths: /incoming
    secret: /var/lib/fileparty/secrets/ship.token
  atlas:
    owner: ed
    perms: r
    secret: /run/secrets/fileparty/atlas.token
```
- `file:/abs/path` as an account's password: the password is that file's content (surrounding
  whitespace dropped). A plain password or an `$argon2id$…` hash still works as before.
- `[tokens]`: `name:` then `owner`, `perms` (letters), optional `paths` (comma-separated
  folders), `secret` (absolute path). Such a token works like one made in the UI
  ([TOKENS.md](TOKENS.md)), is listed as "from config" and is changed only in the config.
- **A missing file is generated** at startup: a 32-character password, or a `fpt_…` token,
  written mode 0600 (missing folders 0700). The log names the path, never the secret. Consumers
  (ship.sh, atlas) read the same file, so nobody copies a secret by hand.
- **A path the server cannot write is an error**, not a silent fallback: secret managers keep
  `/run/secrets` read-only (sops-nix, agenix), so files there must come from them. The error says
  which file and both fixes. Generated secrets belong in a writable state folder
  (`/var/lib/fileparty/secrets/`).
- A token file must hold a token (`fpt_<12 hex>_<secret>`); to make one for a secret manager:
  `echo "fpt_$(openssl rand -hex 6)_$(openssl rand -hex 32)"`.
- Rotation: delete the file (or change it in the secret manager) and restart.
- A secret file readable by everyone on the machine gets a warning in the log.

## nginx
The token decides, not a shared key: requests that carry a token go to fileparty's gate
instead of Authelia; everything else goes to Authelia as before. nginx never sees or stores a
secret, and a request whose token is wrong gets 401 from the gate.
```nginx
# a request carries a token: Bearer, PW:, ?pw=, or Basic "token:fpt_…" (base64 prefix)
map "$http_authorization|$http_pw|$arg_pw" $fp_token {
    "~*^bearer fpt_"           1;
    "~*^basic dG9rZW46Y3B0X"   1;
    "~^[^|]*\|fpt_"            1;
    "~^[^|]*\|[^|]*\|fpt_"     1;
    default                    0;
}

server {
    # … listen, server_name, TLS as today …

    location = /_fp_gate {
        internal;
        proxy_pass http://127.0.0.1:3923/.cpr/auth;
        proxy_pass_request_body off;
        proxy_set_header Content-Length "";
        proxy_set_header Authorization $http_authorization;
        proxy_set_header PW $http_pw;
        proxy_set_header X-Original-URI $request_uri;
    }

    location / {
        error_page 418 = @fp_token;
        if ($fp_token) { return 418; }
        # … Authelia's auth_request and the proxy_pass as today …
    }

    location @fp_token {
        auth_request /_fp_gate;
        proxy_pass http://127.0.0.1:3923;
        # … the same proxy headers as the Authelia path, minus Remote-User …
    }
}
```
The gate checks the token only; fileparty checks it again, with its permissions and folders,
on the real request. The VPN path (trusted networks → `Remote-User`) is unchanged. Changes to
the deployment's config repo are a separate step the user approves (phase 10), and the snippet is to be checked
against the reference deployment's real nginx there.

## NixOS
- Run as an ordinary system user with `StateDirectory=fileparty` (→
  `/var/lib/fileparty`, writable): put `hist` and generated secrets there.
- Secrets a secret manager provides: point `file:` / `secret:` at `/run/secrets/…` and give the
  service user read access (sops-nix `owner =`). Do not point generated ones there.
- Other services that need a token read the generated file (`LoadCredential=` or group-readable
  with a shared group), so adding a client is one `[tokens]` entry and one path.

## Docker / podman
- The image runs as **uid/gid 1000** (`copyparty`), not root; `--user` overrides. Nothing needs
  root: the port is 3923.
- Writable: `/w` (files) and `/var/lib/fileparty` (mount a volume there for `hist` and
  generated secrets, e.g. `-v fileparty-state:/var/lib/fileparty`). Configs in `/cfg`.
- Rootless podman maps uid 1000 to a sub-uid on the host: mount host folders with `:U` (podman
  chowns them) or run with `--userns=keep-id`.
- On SELinux hosts (Fedora) a bind mount also needs `Z` (`-v /srv/files:/w:U,Z`): with `:U`
  alone the container user cannot list the folder and every file answers 404 (seen in session 007).
- Verified (session 007): the image runs as `uid=1000(copyparty)`; a `file:` password and a
  `[tokens]` secret were generated 0600 under `/var/lib/fileparty/secrets`; the gate answered
  204 for the token, anonymous got 401. A fresh `hist` folder is created by the token store
  (first run had failed to open `fileparty-tokens.db` before the indexer made `hist`).

## The program as a normal user
Nothing in fileparty needs root: sandboxing (bubblewrap, Landlock, seccomp) works
unprivileged, the default port is above 1024, and every path it writes is configurable.

_Updated in session-007 — 2026-11-22._
