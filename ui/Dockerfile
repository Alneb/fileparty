# copyparty-ui as an image of static files only. Nothing runs from it: a deployment
# mounts it read-only into the copyparty container (podman --mount type=image)
# at the folder copyparty serves as /ui.
FROM docker.io/library/node:24-alpine AS build
WORKDIR /src
COPY package.json package-lock.json ./
RUN npm ci --no-audit --no-fund
COPY . .
RUN npm run build && test -f dist/index.html

# The image root IS dist/, so mounting the image at the target folder puts
# index.html right there.
FROM scratch
COPY --from=build /src/dist/ /
