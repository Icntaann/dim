"""Validate the mobile protocol examples and compare a candidate's output frames."""

import argparse
import json
from pathlib import Path

from jsonschema import Draft202012Validator, FormatChecker

HERE = Path(__file__).resolve().parent


def read(path):
    return json.loads(path.read_text(encoding="utf-8"))


def check_mobile_page(page, requested_before=None):
    rows = page["messages"]
    ids = [row["messageId"] for row in rows]
    order = [(row["orderKey"], row["messageId"]) for row in rows]
    if len(set(ids)) != len(ids) or order != sorted(order):
        raise ValueError("history page must have unique messages in order")
    if page.get("hasMore") and (not ids or page.get("beforeMessageId") != ids[0]):
        raise ValueError("history continuation must equal the first message ID")
    if requested_before is not None and requested_before == page.get("beforeMessageId"):
        raise ValueError("older page did not advance")


def check_reply(wire, kind, result, params, capabilities):
    if wire == "mobile":
        if kind in ("LoadReply", "OlderReply"):
            check_mobile_page(result, params.get("beforeMessageId"))
        if kind == "LoadReply":
            if params.get("readAccess") and "historySource" not in result:
                raise ValueError("negotiated read access and history source are required")
            if "session_load_summary_v1" in capabilities and "session" not in result:
                raise ValueError("negotiated session summary missing")
            if "session" in result and result["session"]["id"] != params["sessionId"]:
                raise ValueError("load returned another session")
        if kind == "ListReply" and params and "hasMore" not in result:
            raise ValueError("paged list requires hasMore")
        if kind == "ListReply" and not params and result.get("hasMore"):
            raise ValueError("unpaged list must return the complete collection")
        if kind == "UsageReply" and result["sessionId"] != params["sessionId"]:
            raise ValueError("usage returned another session")
        return
    if kind == "AttachReply" and result["sessionId"] != params["sessionId"]:
        raise ValueError("attached to a different session")
    if kind in ("HistoryReply", "DisplayReply"):
        if "through" in params and params["through"] != result["through"]:
            raise ValueError("history cutoff changed")
        if params.get("transcript") and result["nextAfter"] != result["through"]:
            raise ValueError("invalid transcript nextAfter")
        events = result["items"] if kind == "DisplayReply" else result["events"]
        sequences = [event["sequence"] for event in events]
        if sequences != sorted(set(sequences)) or any(
            sequence > result["through"] or ("before" in params and sequence >= params["before"])
            or ("after" in params and sequence <= params["after"]) for sequence in sequences
        ):
            raise ValueError("events outside requested history window or out of order")
    if kind in ("SubmitReply", "LookupReply") and "event" in result:
        if result["event"]["data"].get("submission_id") != params["submissionId"]:
            raise ValueError("input receipt for another submission")


def verify(cases, schemas):
    count = 0
    for case in cases:
        pending = {}
        generation = {"mobile": 0, "appserver": 0}
        for step in case["steps"]:
            for wire in step.get("reset", []):
                generation[wire] += 1
                pending = {key: value for key, value in pending.items() if key[0] != wire}
            for index, entry in enumerate(step["given"] + step["expect"]):
                wire = entry["wire"]
                kind = entry["schema"]
                frame = entry["frame"]
                try:
                    schemas[wire][kind].validate(frame)
                    count += 1
                    if "generation" in entry:
                        observed = entry["generation"]
                        if index >= len(step["given"]) or not 0 <= observed <= generation[wire]:
                            raise ValueError("invalid incoming connection generation")
                        if observed < generation[wire]:
                            continue
                    if "id" in frame:
                        key = wire, frame["id"]
                        if "method" in frame:
                            if key in pending:
                                raise ValueError("request ID already outstanding")
                            pending[key] = kind.removesuffix("Request") + "Reply", frame.get("params", {})
                        else:
                            wanted, params = pending.pop(key)
                            if kind not in (wanted, "ErrorReply"):
                                raise ValueError(f"request expects {wanted}, received {kind}")
                            if kind != "ErrorReply":
                                check_reply(wire, kind, frame["result"], params,
                                            case.get("mobileCapabilities", []))
                except Exception as exc:
                    raise ValueError(f'{case["case"]} / {step["when"]} / {wire}.{kind}: {exc}') from exc
    return count


def compare(cases, candidate):
    expected = {case["case"]: [[{"wire": item["wire"], "frame": item["frame"]} for item in step["expect"]]
                               for step in case["steps"]] for case in cases}
    if expected.keys() != candidate.keys():
        raise ValueError("candidate case names differ from the fixture")
    for name, steps in expected.items():
        if len(candidate[name]) != len(steps):
            raise ValueError(f"{name}: step count differs")
        for index, frames in enumerate(steps):
            actual = candidate[name][index]
            if json.dumps(actual, sort_keys=True) != json.dumps(frames, sort_keys=True):
                raise ValueError(f"{name}, step {index + 1}: output frames differ")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--actual", type=Path, help="JSON object of output frames by case and step")
    args = parser.parse_args()
    validators = {}
    for wire in ("appserver", "mobile"):
        schema = read(HERE / f"{wire}.schema.json")
        Draft202012Validator.check_schema(schema)
        validators[wire] = {
            name: Draft202012Validator({"$ref": f"#/$defs/{name}", "$defs": schema["$defs"]},
                                       format_checker=FormatChecker())
            for name in schema["$defs"]
        }
    cases = read(HERE / "traces.json")
    frames = verify(cases, validators)
    invalid = read(HERE / "invalid-frames.json")
    for sample in invalid:
        validator = validators[sample["wire"]][sample["schema"]]
        request = sample.get("request")
        if request:
            wire, kind, frame = sample["wire"], sample["schema"], sample["frame"]
            if (wire != request["wire"] or kind != request["schema"].removesuffix("Request") + "Reply"
                    or request["frame"]["id"] != frame["id"]):
                raise ValueError(f'{sample["case"]}: mismatched negative fixture')
            validators[wire][request["schema"]].validate(request["frame"])
            validator.validate(frame)
            try:
                check_reply(wire, kind, frame["result"], request["frame"].get("params", {}),
                            sample.get("mobileCapabilities", []))
            except ValueError:
                continue
            raise ValueError(f'{sample["case"]}: invalid exchange was accepted')
        if validator.is_valid(sample["frame"]):
            raise ValueError(f'{sample["case"]}: invalid sample was accepted')
    if args.actual:
        compare(cases, read(args.actual))
    print(f"{len(cases)} traces, {frames} frames verified, {len(invalid)} negative cases rejected")


if __name__ == "__main__":
    main()
