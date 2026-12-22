# The plugin as an OCI artifact: mount it into Traefik as an image volume at
# /plugins-local/src/github.com/darki73/traefik-real-ip (or copy it there).
FROM scratch
COPY plugin.wasm .traefik.yml /
