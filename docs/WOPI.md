# Office editing

fileparty can open documents, spreadsheets and presentations in an online editor that speaks WOPI,
such as Collabora Online or an OnlyOffice-type document server. The file stays on your disk. The
editor reads and saves it through fileparty, with the permissions of the person who opened it.
Several people can edit one document together, also through different share links.

## Setting it up

You need the editor running and reachable from both the browser and fileparty.

```ini
[global]
  hist: /var/lib/fileparty/hist
  wopi
  wopi-url: https://office.example.com       # the editor, for browsers
  wopi-api: http://fileparty:3923            # fileparty, for the editor
```

The editor must accept fileparty's address as a WOPI host (Collabora: `aliasgroup1`; OnlyOffice:
`WOPI_ENABLED=true`). Office files then get an **edit** button in the app.

| option | default | |
|---|---|---|
| `wopi` | off | turns it on |
| `wopi-url` | | the editor's public address |
| `wopi-api` | | how the editor reaches fileparty |
| `wopi-urls: HOST=URL` | | another editor address for people who open fileparty as HOST; repeatable |
| `wopi-accs` | everyone who can read the file | accounts that may open the editor |
| `wopi-ttl` | `1800` | seconds an editing session lasts |
| `wopi-wdel` | off | saving also needs the `d` permission |
| `wopi-crt` | public authorities | a file with the editor's certificate authority, or `no` to skip the check |
| `wopi-gate` | off | see below |

People without write permission get a read-only view.

## Closing the editor to strangers

The editor usually needs a public address, and is then open to everybody. With `wopi-gate`, only
browsers that just opened a document through fileparty get in. Both hosts must be under one domain
and use HTTPS. In nginx, on the editor's host:

```nginx
location / {
    auth_request /_fp_wopi_gate;
    proxy_pass http://office:80;
    # … websocket headers …
}
location = /_fp_wopi_gate {
    internal;
    proxy_pass_request_body off;
    proxy_set_header Content-Length "";
    proxy_pass http://fileparty:3923/.cpr/wopi-gate;
}
location = /.fp-wopi/enter {
    client_max_body_size 16k;
    proxy_pass http://fileparty:3923/.cpr/wopi-enter;
}
location = /hosting/discovery {         # fileparty reads this
    proxy_pass http://office:80;
}
```

## Previews of documents

Thumbnails of office files normally come from the preview inside the file. An OnlyOffice-type
converter can draw the first page of the others, see
[THUMBNAILS.md](THUMBNAILS.md#office-documents).
