#!/usr/bin/env python3
"""Migrate legacy SQLite applications.db and accounts.json into PostgreSQL 17.

Supports:
  1. Direct PostgreSQL connection via `psycopg` (v3) or `psycopg2` if installed.
  2. Zero-dependency fallback via `docker compose exec -T postgres psql` or
     `docker exec -i <container> psql`.

All inserts are idempotent (`ON CONFLICT DO NOTHING` / `WHERE NOT EXISTS`).
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import re
import sqlite3
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any


@dataclass
class ApplicationRow:
    hh_vacancy_id: str
    title: str
    work_schedule: str | None
    url: str | None
    created_at: str | None
    updated_at: str | None
    city: str | None
    company_id: int | None
    company_name: str
    company_url: str | None
    salary_from: int | None
    salary_to: int | None
    salary_currency: str | None
    responses_count: int | None
    applied_at: str | None
    source_db: str


@dataclass
class AccountRow:
    label: str
    enabled: bool
    search_url: str
    cookies_text: str
    resume_id: str | None
    force_letter: bool
    max_responses: int | None
    min_delay_sec: int
    max_delay_sec: int
    dry_run: bool


def normalize_text(value: str) -> str:
    cleaned = re.sub(r"[^\w\s]+", " ", value.lower(), flags=re.UNICODE)
    return re.sub(r"\s+", " ", cleaned).strip()


def build_canonical_key(hh_vacancy_id: str, company_raw: str, title: str) -> str:
    if hh_vacancy_id:
        return f"hh:{hh_vacancy_id}"
    digest = hashlib.sha256(
        f"{normalize_text(company_raw)}::{normalize_text(title)}".encode("utf-8")
    ).hexdigest()[:24]
    return f"legacy:{digest}"


def map_work_format(work_schedule: str | None) -> str | None:
    if not work_schedule:
        return None
    val = work_schedule.strip().lower()
    mapping = {
        "remote": "remote",
        "удаленная работа": "remote",
        "full_day": "office",
        "fullday": "office",
        "полный день": "office",
        "flexible": "hybrid",
        "гибкий график": "hybrid",
        "shift": "shift",
        "fly_in_fly_out": "fly_in_fly_out",
    }
    return mapping.get(val, work_schedule.strip())


def sql_str(value: str | None) -> str:
    if value is None:
        return "NULL"
    safe = value.replace("\x00", "").replace("'", "''")
    return f"'{safe}'"


def sql_int(value: int | None) -> str:
    if value is None:
        return "NULL"
    return str(int(value))


def sql_bool(value: bool) -> str:
    return "TRUE" if value else "FALSE"


def sql_timestamptz(value: str | None) -> str:
    if not value or not str(value).strip():
        return "NOW()"
    return f"{sql_str(str(value).strip())}::timestamptz"


def sql_jsonb(value: Any) -> str:
    encoded = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    return f"{sql_str(encoded)}::jsonb"


def read_sqlite_applications(db_path: Path) -> list[ApplicationRow]:
    if not db_path.exists():
        return []

    conn = sqlite3.connect(str(db_path))
    conn.row_factory = sqlite3.Row
    try:
        tables = {
            row[0]
            for row in conn.execute(
                "SELECT name FROM sqlite_master WHERE type='table'"
            ).fetchall()
        }
        if "applications" not in tables:
            return []

        cursor = conn.execute(
            """
            SELECT
                id,
                name,
                work_schedule,
                url,
                created_at,
                updated_at,
                city,
                company_id,
                company_name,
                company_url,
                salary_from,
                salary_to,
                salary_currency,
                responses_count,
                applied_at
            FROM applications
            ORDER BY id ASC
            """
        )
        rows: list[ApplicationRow] = []
        for rec in cursor.fetchall():
            hh_id = str(rec["id"]).strip() if rec["id"] is not None else ""
            title = (rec["name"] or "").strip() or f"HH Vacancy #{hh_id}"
            company_name = (rec["company_name"] or "").strip()
            rows.append(
                ApplicationRow(
                    hh_vacancy_id=hh_id,
                    title=title,
                    work_schedule=rec["work_schedule"],
                    url=rec["url"],
                    created_at=rec["created_at"],
                    updated_at=rec["updated_at"],
                    city=rec["city"],
                    company_id=rec["company_id"],
                    company_name=company_name,
                    company_url=rec["company_url"],
                    salary_from=rec["salary_from"],
                    salary_to=rec["salary_to"],
                    salary_currency=rec["salary_currency"],
                    responses_count=rec["responses_count"],
                    applied_at=rec["applied_at"],
                    source_db=str(db_path),
                )
            )
        return rows
    finally:
        conn.close()


def resolve_path(raw_value: str | None, base_dir: Path) -> Path | None:
    if not raw_value:
        return None
    p = Path(raw_value).expanduser()
    return p if p.is_absolute() else (base_dir / p).resolve()


def read_accounts_json(
    accounts_path: Path,
) -> tuple[list[AccountRow], list[Path]]:
    if not accounts_path.exists():
        return [], []

    data = json.loads(accounts_path.read_text(encoding="utf-8"))
    if not isinstance(data, dict) or not isinstance(data.get("accounts"), list):
        raise ValueError(f"{accounts_path}: expected JSON object with 'accounts' array")

    base_dir = accounts_path.parent.resolve()
    defaults = data.get("defaults") if isinstance(data.get("defaults"), dict) else {}

    accounts: list[AccountRow] = []
    discovered_dbs: list[Path] = []

    for item in data["accounts"]:
        if not isinstance(item, dict):
            continue
        merged = {**defaults, **item}
        label = str(merged.get("id", "")).strip()
        if not label:
            continue

        account_dir = base_dir / "accounts" / label
        cookies_path = (
            resolve_path(merged.get("cookies"), base_dir) or account_dir / "cookies.txt"
        )
        cookies_text = ""
        if cookies_path.exists() and cookies_path.is_file():
            cookies_text = cookies_path.read_text(encoding="utf-8", errors="replace")

        db_path = (
            resolve_path(merged.get("database"), base_dir)
            or account_dir / "applications.db"
        )
        if db_path.exists():
            discovered_dbs.append(db_path)

        max_responses_raw = merged.get("max_responses")
        max_responses = int(max_responses_raw) if max_responses_raw is not None else None

        accounts.append(
            AccountRow(
                label=label,
                enabled=bool(merged.get("enabled", True)),
                search_url=str(merged.get("search_url", "")).strip(),
                cookies_text=cookies_text,
                resume_id=(
                    str(merged["resume_id"]).strip()
                    if merged.get("resume_id")
                    else None
                ),
                force_letter=bool(merged.get("force_letter", False)),
                max_responses=max_responses,
                min_delay_sec=int(float(merged.get("min_delay", 30))),
                max_delay_sec=int(float(merged.get("max_delay", 60))),
                dry_run=bool(merged.get("dry_run", False)),
            )
        )

    return accounts, discovered_dbs


def generate_migration_sql(
    applications: list[ApplicationRow], accounts: list[AccountRow]
) -> str:
    lines: list[str] = [
        "BEGIN;",
        "",
    ]

    for acc in accounts:
        lines.append(
            "INSERT INTO hh_accounts "
            "(label, enabled, search_url, cookies_text, resume_id, force_letter, "
            "max_responses, min_delay_sec, max_delay_sec, dry_run) VALUES ("
            f"{sql_str(acc.label)}, "
            f"{sql_bool(acc.enabled)}, "
            f"{sql_str(acc.search_url)}, "
            f"{sql_str(acc.cookies_text)}, "
            f"{sql_str(acc.resume_id)}, "
            f"{sql_bool(acc.force_letter)}, "
            f"{sql_int(acc.max_responses)}, "
            f"{sql_int(acc.min_delay_sec)}, "
            f"{sql_int(acc.max_delay_sec)}, "
            f"{sql_bool(acc.dry_run)}"
            ") ON CONFLICT (label) DO NOTHING;"
        )

    if accounts and applications:
        lines.append("")

    for app in applications:
        canonical_key = build_canonical_key(
            app.hh_vacancy_id, app.company_name, app.title
        )
        normalized_title = normalize_text(app.title)
        normalized_company = normalize_text(app.company_name)
        work_format = map_work_format(app.work_schedule)
        first_seen = app.created_at or app.applied_at
        last_seen = app.updated_at or app.applied_at or app.created_at
        external_id = app.hh_vacancy_id or canonical_key
        raw_payload = {
            "id": app.hh_vacancy_id,
            "name": app.title,
            "work_schedule": app.work_schedule,
            "url": app.url,
            "created_at": app.created_at,
            "updated_at": app.updated_at,
            "city": app.city,
            "company_id": app.company_id,
            "company_name": app.company_name,
            "company_url": app.company_url,
            "salary_from": app.salary_from,
            "salary_to": app.salary_to,
            "salary_currency": app.salary_currency,
            "responses_count": app.responses_count,
            "applied_at": app.applied_at,
            "migrated_from": app.source_db,
        }

        lines.append(
            "WITH resolved_company AS (\n"
            "    SELECT COALESCE(\n"
            f"        (SELECT canonical_name FROM company_aliases WHERE normalized_alias = {sql_str(normalized_company)} LIMIT 1),\n"
            f"        {sql_str(app.company_name)}\n"
            "    ) AS company_canonical\n"
            "), inserted_vacancy AS (\n"
            "    INSERT INTO vacancies (\n"
            "        canonical_key, company_canonical, company_raw, title, normalized_title,\n"
            "        salary_from, salary_to, salary_currency, city, work_format,\n"
            "        primary_source, primary_url, hh_vacancy_id, status,\n"
            "        first_seen_at, last_seen_at\n"
            "    )\n"
            "    SELECT\n"
            f"        {sql_str(canonical_key)},\n"
            "        rc.company_canonical,\n"
            f"        {sql_str(app.company_name)},\n"
            f"        {sql_str(app.title)},\n"
            f"        {sql_str(normalized_title)},\n"
            f"        {sql_int(app.salary_from)},\n"
            f"        {sql_int(app.salary_to)},\n"
            f"        {sql_str(app.salary_currency)},\n"
            f"        {sql_str(app.city)},\n"
            f"        {sql_str(work_format)},\n"
            "        'hh',\n"
            f"        {sql_str(app.url)},\n"
            f"        {sql_str(app.hh_vacancy_id or None)},\n"
            "        'applied',\n"
            f"        {sql_timestamptz(first_seen)},\n"
            f"        {sql_timestamptz(last_seen)}\n"
            "    FROM resolved_company rc\n"
            "    ON CONFLICT (canonical_key) DO NOTHING\n"
            "    RETURNING id\n"
            "), target_vacancy AS (\n"
            "    SELECT id FROM inserted_vacancy\n"
            "    UNION ALL\n"
            f"    SELECT id FROM vacancies WHERE canonical_key = {sql_str(canonical_key)}\n"
            "    LIMIT 1\n"
            "), inserted_source AS (\n"
            "    INSERT INTO vacancy_sources (\n"
            "        vacancy_id, source_name, external_id, url, raw_payload,\n"
            "        first_seen_at, last_seen_at\n"
            "    )\n"
            "    SELECT\n"
            "        tv.id,\n"
            "        'hh',\n"
            f"        {sql_str(external_id)},\n"
            f"        {sql_str(app.url)},\n"
            f"        {sql_jsonb(raw_payload)},\n"
            f"        {sql_timestamptz(first_seen)},\n"
            f"        {sql_timestamptz(last_seen)}\n"
            "    FROM target_vacancy tv\n"
            "    ON CONFLICT (source_name, external_id) DO NOTHING\n"
            "    RETURNING vacancy_id\n"
            ")\n"
            "INSERT INTO outcomes (vacancy_id, status, response_at, notes)\n"
            "SELECT\n"
            "    tv.id,\n"
            "    'applied',\n"
            f"    {sql_timestamptz(app.applied_at or last_seen)},\n"
            "    'Migrated from legacy SQLite applications.db'\n"
            "FROM target_vacancy tv\n"
            "WHERE NOT EXISTS (\n"
            "    SELECT 1 FROM outcomes o\n"
            "    WHERE o.vacancy_id = tv.id AND o.status = 'applied'\n"
            ");"
        )

    lines.append("")
    lines.append("COMMIT;")
    return "\n".join(lines) + "\n"


def execute_with_psycopg(sql_script: str, database_url: str) -> bool:
    try:
        import psycopg  # type: ignore[import-not-found]

        with psycopg.connect(database_url) as conn:
            with conn.cursor() as cur:
                cur.execute(sql_script)
            conn.commit()
        return True
    except ImportError:
        pass

    try:
        import psycopg2  # type: ignore[import-not-found]

        conn = psycopg2.connect(database_url)
        try:
            with conn.cursor() as cur:
                cur.execute(sql_script)
            conn.commit()
        finally:
            conn.close()
        return True
    except ImportError:
        return False


def execute_with_docker_psql(
    sql_script: str,
    pg_user: str,
    pg_db: str,
    docker_service: str,
    docker_project: str | None,
    docker_container: str | None,
) -> None:
    if docker_container:
        cmd = [
            "docker",
            "exec",
            "-i",
            docker_container,
            "psql",
            "-v",
            "ON_ERROR_STOP=1",
            "-U",
            pg_user,
            "-d",
            pg_db,
        ]
    else:
        cmd = ["docker", "compose"]
        if docker_project:
            cmd.extend(["-p", docker_project])
        cmd.extend(
            [
                "exec",
                "-T",
                docker_service,
                "psql",
                "-v",
                "ON_ERROR_STOP=1",
                "-U",
                pg_user,
                "-d",
                pg_db,
            ]
        )

    proc = subprocess.run(
        cmd,
        input=sql_script,
        text=True,
        capture_output=True,
        check=False,
    )
    if proc.returncode != 0:
        raise RuntimeError(
            f"psql execution failed (exit {proc.returncode}):\n"
            f"CMD: {' '.join(cmd)}\n"
            f"STDERR:\n{proc.stderr}\n"
            f"STDOUT:\n{proc.stdout}"
        )


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(
        description="Idempotently migrate legacy SQLite applications.db and accounts.json to PostgreSQL 17."
    )
    parser.add_argument(
        "--sqlite-db",
        action="append",
        default=[],
        help="Path to legacy applications.db (repeatable; defaults to ./applications.db if omitted).",
    )
    parser.add_argument(
        "--accounts-json",
        default=None,
        help="Optional path to legacy accounts.json (also discovers per-account SQLite DBs & cookies).",
    )
    parser.add_argument(
        "--database-url",
        default=os.environ.get(
            "DATABASE_URL",
            "postgresql://career_hub:career_hub@127.0.0.1:5432/career_hub",
        ),
        help="PostgreSQL connection URL (used when psycopg/psycopg2 is installed).",
    )
    parser.add_argument(
        "--pg-user",
        default=os.environ.get("POSTGRES_USER", "career_hub"),
        help="PostgreSQL user for docker psql fallback (default: career_hub).",
    )
    parser.add_argument(
        "--pg-db",
        default=os.environ.get("POSTGRES_DB", "career_hub"),
        help="PostgreSQL database for docker psql fallback (default: career_hub).",
    )
    parser.add_argument(
        "--docker-service",
        default="postgres",
        help="docker compose service name for psql fallback (default: postgres).",
    )
    parser.add_argument(
        "--docker-project",
        default=None,
        help="Optional docker compose project name (-p) for psql fallback.",
    )
    parser.add_argument(
        "--docker-container",
        default=None,
        help="Optional explicit Docker container name for `docker exec -i <name> psql`.",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Read inputs and generate SQL without writing to PostgreSQL.",
    )
    parser.add_argument(
        "--dump-sql",
        action="store_true",
        help="Print the generated SQL script to stdout.",
    )
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)

    db_paths: list[Path] = []
    if args.sqlite_db:
        db_paths.extend(Path(p).expanduser().resolve() for p in args.sqlite_db)
    else:
        default_db = Path("applications.db").resolve()
        if default_db.exists():
            db_paths.append(default_db)

    accounts: list[AccountRow] = []
    if args.accounts_json:
        accounts_path = Path(args.accounts_json).expanduser().resolve()
        accounts, discovered_dbs = read_accounts_json(accounts_path)
        for p in discovered_dbs:
            if p not in db_paths:
                db_paths.append(p)

    # Deduplicate applications by hh_vacancy_id (preserving first occurrence)
    seen_keys: set[str] = set()
    applications: list[ApplicationRow] = []
    for db_path in db_paths:
        for row in read_sqlite_applications(db_path):
            key = build_canonical_key(row.hh_vacancy_id, row.company_name, row.title)
            if key in seen_keys:
                continue
            seen_keys.add(key)
            applications.append(row)

    print(
        f"[migrate] Sources: {len(db_paths)} SQLite DB(s), "
        f"{len(applications)} unique application(s), {len(accounts)} account(s)."
    )

    sql_script = generate_migration_sql(applications, accounts)

    if args.dump_sql:
        sys.stdout.write(sql_script)

    if args.dry_run:
        print("[migrate] Dry-run enabled; no changes were written to PostgreSQL.")
        for sample in applications[:5]:
            print(
                f"  - vacancy hh:{sample.hh_vacancy_id} | {sample.company_name or 'N/A'} | "
                f"{sample.title} ({sample.city or 'N/A'})"
            )
        for acc in accounts[:5]:
            print(
                f"  - account {acc.label} | enabled={acc.enabled} | "
                f"cookies={'yes' if acc.cookies_text else 'no'}"
            )
        return 0

    if not applications and not accounts:
        print("[migrate] Nothing to migrate.")
        return 0

    if execute_with_psycopg(sql_script, args.database_url):
        print("[migrate] Migration committed via psycopg.")
    else:
        print("[migrate] psycopg not installed; falling back to Docker psql...")
        execute_with_docker_psql(
            sql_script=sql_script,
            pg_user=args.pg_user,
            pg_db=args.pg_db,
            docker_service=args.docker_service,
            docker_project=args.docker_project,
            docker_container=args.docker_container,
        )
        print("[migrate] Migration committed via Docker psql.")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
