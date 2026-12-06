# Search backend for /news and /fact-check

Chaishire has no internet access of its own. The two commands that need the
outside world go through a SearXNG instance you run, so there is no API key, no
quota, and no account tied to the queries.

Chaishire speaks plain HTTP only, so the instance must be local or at the far
end of a tunnel. Bind it to loopback.

## 1. Run it

Either the AUR package or the official container image works. With podman,
which needs no daemon:

```
podman run -d --name searxng --restart=unless-stopped -p 127.0.0.1:8888:8080 -v ~/.config/searxng:/etc/searxng:Z docker.io/searxng/searxng:latest
```

The first start writes a default `settings.yml` into `~/.config/searxng`.

## 2. The two settings that decide whether it works at all

A fresh instance answers every API request with **403**. Two reasons, both in
`~/.config/searxng/settings.yml`:

```yaml
search:
  formats:
    - html
    - json      # without this, /search?format=json is 403

server:
  limiter: false   # bot detection runs before the format check
```

`limiter: false` is right for an instance only this laptop reaches. Leave the
limiter on and chaishire's requests are refused as non-browser traffic.

Restart after editing:

```
podman restart searxng
```

## 3. Check it from the laptop

```
curl -s 'http://127.0.0.1:8888/search?q=prague+trams&format=json' | head -c 200
```

JSON means done. HTML or a 403 means one of the two settings above did not take.

## 3b. If the instance is HTTPS

chaishire speaks no TLS by design, and `Config::load` refuses a `search.url`
that is not plain `http://`. For an instance behind HTTPS, terminate it on
loopback:

```
python3 deploy/search-proxy.py --listen 127.0.0.1:8088 --upstream https://searx.example
```

Then `search.url = "http://127.0.0.1:8088"`. It forwards only `/search`, so it
cannot serve as a general proxy, and it logs the path without the query string
because the query is what the user searched for.

A public instance is worth thinking about twice: the operator sees your query
text and your address, many refuse `format=json`, and many rate-limit anything
that is not a browser. Your own instance has none of those problems.

## 4. Point chaishire at it

In `~/.config/chaishire/chaishire.toml`:

```toml
[search]
url = "http://127.0.0.1:8888"
results = 5
```

Then `systemctl --user restart chaishire` and try `/news prague trams`.

## What leaves the laptop

SearXNG forwards each query to upstream engines, so the text of a `/news` or
`/fact-check` argument does go out, from your IP, without an account attached.
Nothing else does: ordinary messages never reach it, and `/summarize` works
entirely on the local log.
