# API tokens

A token lets a script or app in without your password. It acts as you, limited to the access and
folders you choose, and you can revoke it at any time.

## Making one

Control panel → **API tokens**: give it a name, access, folders if you want, and an expiry. The
token is shown once. It looks like `fpt_…`.

```sh
curl -H "Authorization: Bearer fpt_…" https://files.example.com/docs/report.pdf -O
curl -H "Authorization: Bearer fpt_…" -T backup.tar https://files.example.com/backups/
```

Programs that only know user names and passwords can send any user name with the token as the
password. Behind the [nginx gate](REVERSE-PROXY.md#scripts-next-to-single-sign-on), use the name
`token`.

A token never has more access than its owner has at that moment. It cannot make other tokens or
change the password.

## In the config

For automated setups, tokens can be declared, with the secret in a file:

```ini
[tokens]
  backup:
    owner: alice
    perms: rw
    paths: /backups
    secret: /var/lib/fileparty/secrets/backup.token
```

A missing file is created with a new token, readable only by the server's user. To rotate it, delete
the file and restart. If a secret manager provides the file, it must contain a token of the same
shape:

```sh
echo "fpt_$(openssl rand -hex 6)_$(openssl rand -hex 32)"
```

## API

Signed in as a user, not with a token:

| request | |
|---|---|
| `GET /.cpr/tokens` | your tokens; `?all` everyone's, for admins |
| `POST /.cpr/tokens` | `{"name": "backup", "perms": "rw", "paths": ["/backups"], "days": 90}` |
| `DELETE /.cpr/tokens/ID` | revoke |
| `GET /.cpr/auth` | with a token: 204 when it is valid, else 401 |
