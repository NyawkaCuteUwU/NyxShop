# ============================================================
# NyxShop Bot — Dockerfile для bothost.ru (многостадийная сборка)
#
# Собирает две вещи: бинарник бота (Rust) и статику MiniApp (Node).
# Обе раздаёт один процесс на одном порту: отдельный слот под Node
# на хостинге не нужен, и CORS не требуется — MiniApp и API живут
# на одном origin.
#
# Dockerfile лежит в корне, контекст сборки — тоже корень: здесь
# workspace Cargo.toml и каталог frontend/. Сборка обычной командой:
#   docker build .
# (bothost.ru находит корневой Dockerfile сам, путь указывать не нужно)
# ============================================================

# --- Статика MiniApp ---
FROM node:20-slim AS frontend
WORKDIR /web

# Сначала только манифесты: слой с зависимостями кэшируется между
# сборками, а код фронтенда меняется чаще.
COPY frontend/package.json frontend/package-lock.json ./
RUN npm ci

COPY frontend/ ./
RUN npm run build

# --- Build stage ---
# 1.98: зависимости (crypto-bigint и др.) требуют edition2024 (Cargo >= 1.85).
# bookworm-вариант — чтобы glibc совпал с рантайм debian:bookworm-slim.
FROM rust:1.98-slim-bookworm AS builder
WORKDIR /src

# Устанавливаем инструменты сборки. libssl-dev нужен openssl-sys: его тянет
# native-tls из reqwest внутри teloxide-fork (на Linux native-tls = OpenSSL).
RUN apt-get update && apt-get install -y --no-install-recommends \
    pkg-config \
    libssl-dev \
    && rm -rf /var/lib/apt/lists/*

# Копируем манифесты сначала для кэширования зависимостей.
# Бот — член workspace, поэтому нужен и его манифест, и заглушка
# исходника на его месте.
COPY Cargo.toml Cargo.lock ./
COPY nyxshop_bot/Cargo.toml nyxshop_bot/Cargo.toml
RUN mkdir -p nyxshop_bot/src && echo "fn main() {}" > nyxshop_bot/src/main.rs
RUN cargo build --release -p nyxshop_bot

# Удаляем заглушку и копируем реальный исходник.
# Миграции едут вместе с ним: sqlx::migrate! читает их при сборке.
RUN rm -rf nyxshop_bot/src target/release/deps/nyxshop_bot*
COPY nyxshop_bot/ nyxshop_bot/
RUN cargo build --release -p nyxshop_bot

# --- Runtime stage ---
FROM debian:bookworm-slim

# Сертификаты для HTTPS (CryptoPay API) и libssl3: бинарник линкуется
# с OpenSSL динамически (native-tls из teloxide-fork), в slim-образе её нет.
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    libssl3 \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

# Бинарник кладем в /usr/local/bin (вне /app, т.к. /app монтируется с исходниками)
COPY --from=builder /src/target/release/nyxshop_bot /usr/local/bin/nyxshop_bot

# Собранный фронтенд MiniApp: бот раздаёт его сам, отдельный веб-сервер не нужен.
# Путь не в /app — там исходники хостинга.
COPY --from=frontend /web/dist /opt/nyxshop/webapp

# Каталог для данных (SQLite и т.п.) — монтируется хостингом
RUN mkdir -p /app/data
VOLUME /app/data

# Порт из переменной окружения PORT (требуется bothost.ru)
ENV PORT=8080
# Каталог собранного фронтенда: бот отдаёт MiniApp и API с одного origin
ENV WEBAPP_DIR=/opt/nyxshop/webapp
EXPOSE 8080

CMD ["/usr/local/bin/nyxshop_bot"]
