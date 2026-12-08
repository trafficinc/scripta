#!/usr/bin/env python3
"""Bridge frozen public-API controls to historical test workers; no gate promotion."""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import platform
import re
import statistics
import subprocess

from run import CASES, YIELDS, digest, measure

HERE = Path(__file__).resolve().parent
FIXTURES = json.loads((HERE / "control-fixtures.json").read_text())


def extract_fixtures(source):
    """Reject fixture drift; recognizes the benchmark's literal-only source table."""
    source = source.decode("utf-8")
    block = source.split("let (body, expected, yields) = match case.as_str() {", 1)[1].split('_ => panic!("unknown case")', 1)[0]
    rows = re.findall(r'"([a-z_]+)" => \(\s*("(?:[^"\\]|\\.)*"),\s*([\d_]+),\s*(\d+),?\s*\)', block)
    template = json.loads(re.search(r'let source = format!\(\s*("(?:[^"\\]|\\.)*")', source)[1])
    fixtures = {name: {"source": template.format(body=json.loads(body)),
                       "expected": int(expected.replace("_", ""))+19,
                       "iterations": 2000 if name == "startup" else 5, "yields": int(yields)}
                for name, body, expected, yields in rows}
    if len(rows) != 10 or set(fixtures) != set(CASES) | set(YIELDS):
        raise ValueError("incomplete benchmark fixture extraction")
    return fixtures


def validate(row, case, placement):
    fixture = FIXTURES[case]
    emitted = 1000*fixture["iterations"]*56 if case in ("output", "output_hints") else 0
    if (row.get("protocol") != "public_control_v1" or row.get("case") != case
            or row.get("placement") != placement or row.get("source") != fixture["source"]
            or row.get("expected") != fixture["expected"] or row.get("iterations") != fixture["iterations"]
            or row.get("yields_per_task") != fixture["yields"] or row.get("emitted_bytes") != emitted
            or type(row.get("runtime_bytes")) is not int or row["runtime_bytes"] <= 0
            or type(row.get("runtime_alignment")) is not int or row["runtime_alignment"] <= 0
            or len(row.get("observations_ns", [])) != 51
            or any(type(n) is not int or n <= 0 for n in row["observations_ns"])):
        raise ValueError("invalid public control identity, result, output or observations")
    row["median_ns_per_task"] = statistics.median(row["observations_ns"]) / fixture["iterations"]
    return row


def public_measure(worker, case, placement):
    result = subprocess.run([str(worker), case, placement], check=True, capture_output=True,
                            text=True, timeout=120, env=dict(os.environ))
    rows = [line.removeprefix("CONTROL_BENCH ") for line in result.stdout.splitlines()
            if line.startswith("CONTROL_BENCH ")]
    if len(rows) != 1:
        raise ValueError("missing or repeated public control marker")
    return validate(json.loads(rows[0]), case, placement)


def comparisons(rows):
    pairs = (("public_thread_b", "public_thread_a"), ("public_main", "public_thread_a"),
             ("candidate_direct", "public_thread_a"), ("candidate_select_direct", "public_thread_a"),
             ("reference_direct", "public_thread_a"), ("reference_loan_direct", "public_thread_a"),
             ("candidate_direct", "reference_direct"),
             ("candidate_select_coroutine", "candidate_select_direct"),
             ("candidate_select_coroutine", "public_thread_a"))
    summary = []
    for case in dict.fromkeys(row["case"] for row in rows):
        group = [row for row in rows if row["case"] == case]
        result = {"case": case, "comparisons": {}}
        for numerator, denominator in pairs:
            ratios = [row["measurements"][numerator]["median_ns_per_task"]
                      / row["measurements"][denominator]["median_ns_per_task"] for row in group]
            result["comparisons"][numerator+"_to_"+denominator] = {
                "round_ratios": ratios, "median_ratio": statistics.median(ratios),
                "any_round_above_5_percent": any(r > 1.05 for r in ratios)}
        summary.append(result)
    return summary


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--control", type=Path, required=True)
    parser.add_argument("--control-receipt", type=Path, required=True)
    parser.add_argument("--candidate", type=Path, required=True)
    parser.add_argument("--candidate-receipt", type=Path, required=True)
    parser.add_argument("--candidate-source", type=Path, required=True)
    parser.add_argument("--reference", type=Path, required=True)
    parser.add_argument("--reference-receipt", type=Path, required=True)
    parser.add_argument("--reference-source", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--rounds", type=int, default=9)
    parser.add_argument("--case", choices=CASES, action="append")
    args = parser.parse_args()
    if not 5 <= args.rounds <= 100:
        parser.error("use 5..100 rounds")
    workers = {}
    for name in ("control", "candidate", "reference"):
        path = getattr(args, name).resolve()
        receipt = json.loads(getattr(args, name+"_receipt").read_text())
        if digest(path) != receipt["worker"]["sha256"]:
            raise ValueError("worker differs from build receipt")
        workers[name] = {"path": str(path), "sha256": digest(path)}
    for source in (args.candidate_source, args.reference_source):
        if extract_fixtures(source.read_bytes()) != FIXTURES:
            raise ValueError("test worker fixtures differ from public control")
    report = {"schema": 1, "stage": "frozen_public_control_bridge",
              "decision": "DIAGNOSTIC_NO_GATE_PROMOTION", "workers": workers,
              "utc": datetime.now(timezone.utc).isoformat(), "platform": platform.platform(),
              "machine": platform.machine(), "rustc": subprocess.check_output(["rustc", "-vV"], text=True),
              "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
              "driver_sha256": digest(Path(__file__)), "fixtures_sha256": digest(HERE / "control-fixtures.json"),
              "candidate_fixture_source_sha256": digest(args.candidate_source),
              "reference_fixture_source_sha256": digest(args.reference_source),
              "limits": ["diagnostic bridge; original5%/10us gate decisions unchanged",
                         "public control uses non-test library layout and minimal direct callback",
                         "thread control uses fixed2MiB worker thread; main control runs on process main thread",
                         "test workers retain cfg(test) instrumentation and experimental callback captures",
                         "public thread A/B use identical executable as a repeatability control",
                         "no persistent scaling/RSS or production fiber acceptance measured"],
              "measurements": [], "complete": False}
    cases = list(dict.fromkeys(args.case or CASES))
    with args.output.open("x") as output:
        try:
            for trial in range(args.rounds):
                for index, case in enumerate(cases if trial % 2 == 0 else reversed(cases)):
                    modes = ["public_thread_a", "candidate_direct", "reference_direct", "public_main",
                             "candidate_select_direct", "candidate_select_coroutine", "reference_loan_direct", "public_thread_b"]
                    offset = (trial+index) % len(modes)
                    modes = modes[offset:] + modes[:offset]
                    if (trial+index) % 2:
                        modes.reverse()
                    values = {}
                    for mode in modes:
                        if mode.startswith("public_"):
                            values[mode] = public_measure(args.control.resolve(), case, "main" if mode == "public_main" else "thread")
                        elif mode.startswith("candidate_"):
                            values[mode] = measure(args.candidate.resolve(), mode.removeprefix("candidate_"), case)
                        else:
                            values[mode] = measure(args.reference.resolve(), mode.removeprefix("reference_"), case)
                    report["measurements"].append({"round": trial+1, "case": case, "order": modes, "measurements": values})
                    print(f"round {trial+1} {case} complete", flush=True)
            report["comparisons"] = comparisons(report["measurements"])
            report["complete"] = True
        finally:
            json.dump(report, output, indent=2)
            output.write("\n")


if __name__ == "__main__":
    main()
