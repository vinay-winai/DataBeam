"""Retry CI or Release jobs whose GitHub-hosted runner was never acquired."""

import json
import os
import subprocess
import sys
from datetime import datetime, timedelta, timezone
from pathlib import Path
from urllib.parse import quote


CAPACITY_ERROR = "The job was not acquired by Runner of type hosted even after multiple attempts"
FAILED = {"failure", "cancelled"}
ALLOWED_WORKFLOWS = {
    ".github/workflows/ci.yml",
    ".github/workflows/release.yml",
    ".github/workflows/upstream-croc-compat.yml",
    ".github/workflows/upstream-sendme-compat.yml",
}


def api(path, *, method="GET", paginate=False):
    command = ["gh", "api", "--method", method, f"repos/{os.environ['GITHUB_REPOSITORY']}/{path}"]
    if paginate:
        command.extend(["--paginate", "--slurp"])
    response = subprocess.run(command, check=True, capture_output=True, text=True)
    return json.loads(response.stdout) if response.stdout else None


def capacity_failed_jobs(run_id, *, exclude_job_name=None):
    run_path = f"actions/runs/{run_id}"
    pages = api(f"{run_path}/attempts/1/jobs?per_page=100", paginate=True)
    failed_jobs = [
        job for page in pages for job in page["jobs"]
        if job["name"] != exclude_job_name
        and job["conclusion"] not in {"success", "skipped", "neutral"}
    ]
    capacity_jobs = []
    for job in failed_jobs:
        if job["conclusion"] not in FAILED or job["runner_id"] or job["steps"]:
            continue
        check_id = int(job["check_run_url"].rsplit("/", 1)[1])
        annotations = api(f"check-runs/{check_id}/annotations?per_page=100", paginate=True)
        if any(
            item["annotation_level"] == "failure" and item["message"].strip() == CAPACITY_ERROR
            for page in annotations for item in page
        ):
            capacity_jobs.append(job)
    return failed_jobs, capacity_jobs


def retry_path(run):
    workflow_path = run["path"].split("@", 1)[0]
    if (
        run["status"] != "completed"
        or run["conclusion"] not in FAILED
        or run["run_attempt"] != 1
        or workflow_path not in ALLOWED_WORKFLOWS
    ):
        return None

    run_path = f"actions/runs/{run['id']}"
    failed_jobs, capacity_jobs = capacity_failed_jobs(run["id"])
    if not capacity_jobs or len(capacity_jobs) != len(failed_jobs):
        return None
    if workflow_path in {
        ".github/workflows/release.yml",
        ".github/workflows/upstream-croc-compat.yml",
    }:
        # Re-run failed jobs plus any skipped dependent jobs.
        return f"{run_path}/rerun-failed-jobs"
    if len(capacity_jobs) == 1:
        return f"actions/jobs/{capacity_jobs[0]['id']}/rerun"
    return f"{run_path}/rerun-failed-jobs"


def ref_matches_sha(ref_path, expected_sha):
    ref_obj = api(ref_path)["object"]
    if ref_obj["type"] == "tag":
        return api(f"git/tags/{ref_obj['sha']}")["object"]["sha"] == expected_sha
    return ref_obj["sha"] == expected_sha


def still_current(run):
    workflow_path = run["path"].split("@", 1)[0]
    ref_name = quote(run["head_branch"], safe="/")
    if workflow_path == ".github/workflows/upstream-croc-compat.yml":
        if run["event"] in {"schedule", "workflow_dispatch"}:
            return ref_matches_sha(f"git/ref/heads/{ref_name}", run["head_sha"])
        return False
    if workflow_path == ".github/workflows/release.yml":
        if run["event"] == "push":
            return ref_matches_sha(f"git/ref/tags/{ref_name}", run["head_sha"])
        if run["event"] == "workflow_dispatch":
            return ref_matches_sha(f"git/ref/heads/{ref_name}", run["head_sha"])
        return False
    if run["event"] == "push":
        return ref_matches_sha(f"git/ref/heads/{ref_name}", run["head_sha"])
    if run["event"] == "pull_request":
        for entry in run["pull_requests"]:
            pull = api(f"pulls/{entry['number']}")
            if pull["state"] == "open" and pull["head"]["sha"] == run["head_sha"]:
                return True
    return False


def main(argv):
    if argv[0] == "check-capacity-only":
        if len(argv) not in {2, 3}:
            raise SystemExit("Usage: retry_ci_capacity.py check-capacity-only <run_id> [exclude_job_name]")
        run_id = int(argv[1])
        exclude = argv[2] if len(argv) == 3 else None
        failed_jobs, capacity_jobs = capacity_failed_jobs(run_id, exclude_job_name=exclude)
        capacity_only = bool(capacity_jobs) and len(capacity_jobs) == len(failed_jobs)
        with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
            output.write(f"capacity_only={str(capacity_only).lower()}\n")
        print(f"capacity_only={capacity_only} (failed={len(failed_jobs)}, capacity={len(capacity_jobs)})")
        return

    mode = argv[0]
    event = json.loads(Path(os.environ["GITHUB_EVENT_PATH"]).read_text(encoding="utf-8"))
    run_id = int(event["workflow_run"]["id"])
    run = api(f"actions/runs/{run_id}")
    path = retry_path(run)
    if mode == "inspect":
        with Path(os.environ["GITHUB_OUTPUT"]).open("a", encoding="utf-8") as output:
            output.write(f"retry={str(path is not None).lower()}\n")
        print("Hosted runner capacity failure confirmed." if path else "No eligible capacity failure.")
        return
    if not path or not still_current(run):
        print("The CI run is no longer eligible for a retry.")
        return
    completed_at = datetime.fromisoformat(run["updated_at"].replace("Z", "+00:00"))
    if datetime.now(timezone.utc) < completed_at + timedelta(hours=1):
        raise SystemExit("Retry is too early. Set the ci-capacity-retry environment wait timer to 60 minutes.")
    latest = api(f"actions/runs/{run_id}")
    if latest["status"] != "completed" or latest["run_attempt"] != 1:
        print("The CI run was already retried.")
        return
    api(path, method="POST")
    print(f"Requested a capacity retry for CI run {run_id}.")


if __name__ == "__main__":
    if len(sys.argv) < 2 or sys.argv[1] not in {"inspect", "retry", "check-capacity-only"}:
        raise SystemExit("Usage: retry_ci_capacity.py {inspect|retry|check-capacity-only}")
    try:
        main(sys.argv[1:])
    except subprocess.CalledProcessError as error:
        raise SystemExit(error.stderr.strip() or "GitHub API request failed.") from error
