# Reverse proxy and single sign-on

fileparty speaks plain HTTP. Put a reverse proxy in front of it for HTTPS, and keep fileparty's port
closed to everyone else.

## nginx

```nginx
server {
    listen 443 ssl;
    http2 on;
    server_name files.example.com;
    # ssl_certificate …

    client_max_body_size 0;            # uploads of any size
    proxy_request_buffering off;       # uploads go straight through
    proxy_buffering off;
    proxy_read_timeout 1h;

    location / {
        proxy_pass http://127.0.0.1:3923;
        proxy_http_version 1.1;
        proxy_set_header Connection "";
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_set_header X-Forwarded-Proto $scheme;
    }
}
```

## Caddy

```
files.example.com {
    reverse_proxy 127.0.0.1:3923
}
```

## Real client addresses

Bans and logs need the visitor's address, not the proxy's. fileparty believes the
`X-Forwarded-For` header only when it comes from a trusted proxy:

| option | default | |
|---|---|---|
| `xff-src` | `127.0.0.0/8, ::1/128` | networks your proxy connects from. A proxy in another container needs its network here, such as `172.18.0.0/16` |
| `xff-hdr` | `x-forwarded-for` | another header, such as `cf-connecting-ip` |

## Single sign-on

With Authelia, Authentik, oauth2-proxy or similar, the proxy checks who somebody is and passes the
name in a header:

```ini
[global]
  xff-src: 172.18.0.0/16
  idp-h-usr: remote-user
  idp-h-grp: remote-groups

[/family]
  /srv/family
  accs:
    r: @family              # a group from the header
    rwmda: alice
```

The header is believed only from an `xff-src` address. Your proxy must **always** set or clear it,
so that visitors cannot send it themselves.

| option | |
|---|---|
| `idp-h-usr`, `idp-h-grp` | the headers with the user and the groups |
| `idp-gsep` | the characters between groups |
| `idp-users: FILE` | a JSON list of current users. With it, a person removed there also loses their API tokens. The format is `{"alice": {"groups": ["family"], "disabled": false}}` |

Share links are for people without an account, so let `/share/` through without a sign-in:

```nginx
location /share/ {
    proxy_pass http://127.0.0.1:3923;
    # the same proxy_set_header lines, and an empty Remote-User
    proxy_set_header Remote-User "";
}
```

Under `/share/` fileparty answers share visitors only, and never as an account.

### Scripts next to single sign-on

Requests with an [API token](TOKENS.md) can skip the sign-in page. nginx asks fileparty whether the
token is valid, so it needs no secret itself:

```nginx
map "$http_authorization|$http_pw|$arg_pw" $fp_token {
    "~*^bearer fpt_"           1;
    "~*^basic dG9rZW46Y3B0X"   1;   # Basic with the user name "token"
    "~^[^|]*\|fpt_"            1;
    "~^[^|]*\|[^|]*\|fpt_"     1;
    default                    0;
}

server {
    # …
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
        # … the sign-on's auth_request and the proxy_pass …
    }

    location @fp_token {
        auth_request /_fp_gate;
        proxy_pass http://127.0.0.1:3923;
        # … the same headers, and an empty Remote-User …
    }
}
```
