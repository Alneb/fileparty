# Metrics

With `stats`, fileparty reports numbers for Prometheus at `/.cpr/metrics`.

```ini
[global]
  stats
  stats-u: prometheus        # may read them, besides admins
```

```yaml
scrape_configs:
  - job_name: fileparty
    metrics_path: /.cpr/metrics
    basic_auth: { username: prometheus, password_file: /run/secrets/fileparty }
    static_configs: [{ targets: ["fileparty:3923"] }]
```

| metric | |
|---|---|
| `cpp_uptime_seconds`, `cpp_boot_unixtime_seconds` | running time, start |
| `cpp_http_conns` | open connections |
| `cpp_http_reqs_total` | requests since the start |
| `cpp_active_dl` | large transfers going on |
| `cpp_active_bans`, `cpp_total_bans` | banned addresses |
| `cpp_disk_size_bytes`, `cpp_disk_free_bytes` | per folder: its disk |
| `cpp_vol_bytes`, `cpp_vol_files` | per folder: size and files, when it is indexed |
| `cpp_unf_bytes`, `cpp_unf_files` | per folder: unfinished uploads |

The names are the same as copyparty's, so its dashboards work. `nos-hdd`, `nos-vol` and `nos-unf`
leave out the disk, folder and unfinished-upload groups.

For a plain "is it up" check, `GET /.cpr/health` answers `ok` to everyone.
