# API reference

`POST /index` with a JSON document. `POST /search` with `{"query":"...","k":10}`. `GET /health`. `GET /stats`. The CLI mirrors the same operations with `index`, `search`, `serve`, `bench`, `merge`, and `generate`.

## Errors

Errors are returned as typed values or non-zero exit codes. See the source
for the exact error names and the README for the client-visible behavior.
