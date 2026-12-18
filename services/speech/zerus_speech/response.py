"""One bounded speech response, shared by local transports."""
import json
from sqlite3 import Error as sqlite_error

from .jobs import AdmissionError, canonical_uuid


def response(jobs, raw):
    request = None
    try:
        if not raw:
            raise ValueError("Speech request is too large or incomplete")
        request = json.loads(raw)
        if not isinstance(request, dict):
            raise ValueError("Speech request must be an object")
        result = jobs.handle(request)
    except AdmissionError as error:
        result = {"schema": 1, "state": "failed", "error_code": error.code, "error": str(error)}
    except (ValueError, TypeError, KeyError, RecursionError) as error:
        result = {"schema": 1, "state": "failed", "error_code": "invalid_request", "error": str(error)[:256]}
    except (OSError, sqlite_error):
        result = {"schema": 1, "state": "failed", "error_code": "service_failure", "error": "Speech service request failed"}
    if "job_id" not in result and isinstance(request, dict):
        try:
            result["job_id"] = canonical_uuid(request.get("request_id", request.get("job_id")))
        except (ValueError, TypeError):
            pass
    return json.dumps(result, ensure_ascii=False, separators=(",", ":")).encode()
