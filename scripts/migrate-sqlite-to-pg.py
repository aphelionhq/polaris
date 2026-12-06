#!/usr/bin/env python3
"""Migrate Polaris SQLite database into an initialized PostgreSQL database via COPY."""

from __future__ import annotations

import argparse
import os
import shlex
import sqlite3
import subprocess
import sys


def build_psql_base(args: argparse.Namespace) -> list[str]:
    if args.database_url:
        return ["psql", args.database_url, "-v", "ON_ERROR_STOP=1", "-X"]
    cmd = shlex.split(args.psql_cmd[0]) if len(args.psql_cmd) == 1 else list(args.psql_cmd)
    return [*cmd, "-v", "ON_ERROR_STOP=1", "-X"]


def run_psql_query(psql_base: list[str], sql: str) -> str:
    res = subprocess.run(
        [*psql_base, "-AtF", "\t", "-c", sql],
        check=True,
        capture_output=True,
        text=True,
    )
    return res.stdout


def escape_copy_cell(val: object) -> str:
    if val is None:
        return r"\N"
    if isinstance(val, bool):
        return "1" if val else "0"
    if isinstance(val, (int, float)):
        return str(val)
    if isinstance(val, bytes):
        text = val.decode("utf-8", errors="replace")
    else:
        text = str(val)
    text = text.replace("\x00", "")
    return (
        text.replace("\\", "\\\\")
        .replace("\t", "\\t")
        .replace("\n", "\\n")
        .replace("\r", "\\r")
    )


def pg_quote_ident(ident: str) -> str:
    return '"' + ident.replace('"', '""') + '"'


def main() -> int:
    parser = argparse.ArgumentParser(description="Migrate Polaris SQLite DB to PostgreSQL")
    parser.add_argument("--sqlite", required=True, help="Path to source SQLite database file")
    target = parser.add_mutually_exclusive_group(required=True)
    target.add_argument("--database-url", help="Target PostgreSQL connection URL")
    target.add_argument(
        "--psql-cmd",
        nargs="+",
        help="Base psql command (e.g. 'docker exec -i orbit-postgres psql -U orbit -d db_orbit_polaris')",
    )
    args = parser.parse_args()

    if not os.path.exists(args.sqlite):
        print(f"ERROR: SQLite file not found: {args.sqlite}", file=sys.stderr)
        return 1

    psql_base = build_psql_base(args)
    sq = sqlite3.connect(f"file:{os.path.abspath(args.sqlite)}?mode=ro", uri=True)
    sq.text_factory = bytes

    sqlite_tables = [
        row[0].decode("utf-8") if isinstance(row[0], bytes) else row[0]
        for row in sq.execute(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%' ORDER BY name"
        ).fetchall()
    ]

    pg_cols_raw = run_psql_query(
        psql_base,
        "SELECT table_name, column_name, COALESCE(column_default, '') FROM information_schema.columns "
        "WHERE table_schema = 'public' ORDER BY table_name, ordinal_position",
    )
    pg_schema: dict[str, list[str]] = {}
    pg_serials: dict[str, list[str]] = {}
    for line in pg_cols_raw.splitlines():
        if not line:
            continue
        tbl, col, col_default = line.split("\t", 2)
        pg_schema.setdefault(tbl, []).append(col)
        if col_default.startswith("nextval("):
            pg_serials.setdefault(tbl, []).append(col)

    migrations: list[tuple[str, str, list[tuple[str, str]], int]] = []
    for sq_table in sqlite_tables:
        pg_table = sq_table.lower()
        pg_cols = pg_schema.get(pg_table)
        if not pg_cols:
            print(f"SKIP: SQLite table '{sq_table}' has no matching PG table '{pg_table}'")
            continue
        pg_col_set = set(pg_cols)
        sq_cols_info = sq.execute(f"PRAGMA table_info({pg_quote_ident(sq_table)})").fetchall()
        sq_cols = [
            c[1].decode("utf-8") if isinstance(c[1], bytes) else c[1]
            for c in sq_cols_info
        ]
        matched = [(c, c.lower()) for c in sq_cols if c.lower() in pg_col_set]
        if not matched:
            continue
        expected_count = int(
            sq.execute(f"SELECT COUNT(*) FROM {pg_quote_ident(sq_table)}").fetchone()[0]
        )
        migrations.append((sq_table, pg_table, matched, expected_count))

    if not migrations:
        print("ERROR: No matching tables found between SQLite and PostgreSQL", file=sys.stderr)
        return 1

    proc = subprocess.Popen(
        psql_base,
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding="utf-8",
    )
    assert proc.stdin is not None

    truncate_list = ", ".join(pg_quote_ident(pg_t) for _, pg_t, _, _ in migrations)
    try:
        proc.stdin.write("BEGIN;\n")
        proc.stdin.write(f"TRUNCATE TABLE {truncate_list} RESTART IDENTITY CASCADE;\n")

        for sq_table, pg_table, matched, expected_count in migrations:
            if expected_count > 0:
                sq_select = ", ".join(pg_quote_ident(sc) for sc, _ in matched)
                pg_cols_sql = ", ".join(pg_quote_ident(pc) for _, pc in matched)
                proc.stdin.write(
                    f"COPY {pg_quote_ident(pg_table)} ({pg_cols_sql}) FROM STDIN;\n"
                )
                cur = sq.execute(f"SELECT {sq_select} FROM {pg_quote_ident(sq_table)}")
                while True:
                    batch = cur.fetchmany(2000)
                    if not batch:
                        break
                    lines = [
                        "\t".join(escape_copy_cell(cell) for cell in row) for row in batch
                    ]
                    proc.stdin.write("\n".join(lines) + "\n")
                proc.stdin.write("\\.\n")

            for serial_col in pg_serials.get(pg_table, []):
                tbl_lit = pg_quote_ident(pg_table).replace("'", "''")
                col_lit = serial_col.replace("'", "''")
                qtbl = pg_quote_ident(pg_table)
                qcol = pg_quote_ident(serial_col)
                proc.stdin.write(
                    f"SELECT setval(pg_get_serial_sequence('{tbl_lit}', '{col_lit}'), "
                    f"COALESCE((SELECT MAX({qcol}) FROM {qtbl}), 1), "
                    f"EXISTS(SELECT 1 FROM {qtbl}));\n"
                )

        proc.stdin.write("COMMIT;\n")
    except BrokenPipeError:
        pass
    if proc.stdin is not None:
        try:
            proc.stdin.close()
        except BrokenPipeError:
            pass
        proc.stdin = None
    stdout, stderr = proc.communicate()
    if proc.returncode != 0:
        print(f"ERROR: PostgreSQL COPY failed (exit {proc.returncode}):\n{stderr}", file=sys.stderr)
        return proc.returncode or 1

    count_parts = [
        f"SELECT '{pg_t}' AS tbl, COUNT(*)::bigint AS cnt FROM {pg_quote_ident(pg_t)}"
        for _, pg_t, _, _ in migrations
    ]
    pg_counts_raw = run_psql_query(psql_base, " UNION ALL ".join(count_parts))
    pg_counts: dict[str, int] = {}
    for line in pg_counts_raw.splitlines():
        if line:
            tbl, cnt = line.split("\t", 1)
            pg_counts[tbl] = int(cnt)

    mismatches = 0
    print(f"{'Table':<24} {'SQLite':>10} {'Postgres':>10} {'Status':>10}")
    print("-" * 58)
    for sq_table, pg_table, _, expected in migrations:
        actual = pg_counts.get(pg_table, -1)
        ok = actual == expected
        if not ok:
            mismatches += 1
        print(f"{sq_table:<24} {expected:>10} {actual:>10} {'OK' if ok else 'MISMATCH':>10}")

    if mismatches:
        print(f"ERROR: {mismatches} table row-count mismatch(es)", file=sys.stderr)
        return 1
    print("All migrated table row counts match 100%.")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
