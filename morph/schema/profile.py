"""EnvironmentProfile: the portable JSON description of a machine's conditions."""

from enum import StrEnum
from typing import Any

from pydantic import BaseModel, model_validator


class FieldStatus(StrEnum):
    CAPTURED = "captured"
    REQUESTED = "requested"
    REPRODUCED = "reproduced"
    APPROXIMATED = "approximated"
    UNAVAILABLE = "unavailable"


class ProfileField(BaseModel):
    value: Any
    status: FieldStatus = FieldStatus.REQUESTED


class OSInfo(BaseModel):
    family: ProfileField
    version: ProfileField
    kernel_version: ProfileField | None = None


class CPUInfo(BaseModel):
    architecture: ProfileField
    cores: ProfileField
    logical_processors: ProfileField
    clock_mhz: ProfileField | None = None
    quota_percent: ProfileField | None = None


class MemoryInfo(BaseModel):
    total_mb: ProfileField
    swap_mb: ProfileField | None = None
    pressure_percent: ProfileField | None = None


class LocaleInfo(BaseModel):
    # POSIX locale name usable as LC_ALL ("en_US.UTF-8"); timezone is an IANA
    # zone name ("Asia/Kolkata") that a child can interpret via TZ.
    locale: ProfileField
    timezone: ProfileField
    # BCP-47 companion of `locale` ("en-US"), for display and Windows targets.
    language_tag: ProfileField | None = None


class FilesystemInfo(BaseModel):
    case_sensitive: ProfileField
    filesystem_type: ProfileField | None = None
    read_only: ProfileField | None = None
    disk_space_limit_mb: ProfileField | None = None
    disk_read_latency_ms: ProfileField | None = None
    disk_write_latency_ms: ProfileField | None = None


class NetworkInfo(BaseModel):
    latency_ms: ProfileField
    packet_loss_percent: ProfileField
    bandwidth_mbps: ProfileField | None = None
    jitter_ms: ProfileField | None = None
    available: ProfileField | None = None
    connection_type: ProfileField | None = None


class ProcessInfo(BaseModel):
    timeout_s: ProfileField | None = None
    max_processes: ProfileField | None = None
    thread_limit: ProfileField | None = None
    fd_limit: ProfileField | None = None


#: Hard limits for numeric fields: what a value can physically be, not the
#: narrower slider ranges in schema/parameters.py (a captured host may exceed
#: those). ``None`` is "no upper limit". A typo such as a negative latency is
#: rejected here instead of silently becoming "no condition applied".
NUMERIC_BOUNDS: dict[str, tuple[float, float | None]] = {
    "cpu.cores": (1, None),
    "cpu.logical_processors": (1, None),
    "cpu.clock_mhz": (0, None),
    "cpu.quota_percent": (0, None),
    "memory.total_mb": (1, None),
    "memory.swap_mb": (0, None),
    "memory.pressure_percent": (0, 100),
    "network.latency_ms": (0, None),
    "network.packet_loss_percent": (0, 100),
    "network.bandwidth_mbps": (0, None),
    "network.jitter_ms": (0, None),
    "filesystem.disk_space_limit_mb": (0, None),
    "filesystem.disk_read_latency_ms": (0, None),
    "filesystem.disk_write_latency_ms": (0, None),
    "process.timeout_s": (0, None),
    "process.max_processes": (1, None),
    "process.thread_limit": (1, None),
    "process.fd_limit": (1, None),
}


def check_numeric(path: str, value: Any) -> str | None:
    """Why `value` is not acceptable for the numeric field at `path`, or None."""
    low, high = NUMERIC_BOUNDS[path]
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return f"{path} must be a number, got {value!r}"
    if value != value or value in (float("inf"), float("-inf")):
        return f"{path} must be a finite number"
    if value < low or (high is not None and value > high):
        limit = f"between {low:g} and {high:g}" if high is not None else f"at least {low:g}"
        return f"{path} must be {limit}, got {value:g}"
    return None


class EnvironmentProfile(BaseModel):
    version: str = "1.0"
    os: OSInfo
    cpu: CPUInfo
    memory: MemoryInfo
    locale: LocaleInfo
    filesystem: FilesystemInfo | None = None
    network: NetworkInfo | None = None
    process: ProcessInfo | None = None
    env_vars: dict[str, str] = {}

    @model_validator(mode="after")
    def _values_in_range(self) -> "EnvironmentProfile":
        problems = []
        for path in NUMERIC_BOUNDS:
            section, name = path.split(".")
            field = getattr(getattr(self, section, None), name, None)
            # None is an UNAVAILABLE field; -1 is the OS spelling of "unlimited" for a limit.
            if field is None or field.value is None or (section == "process" and field.value == -1):
                continue
            problem = check_numeric(path, field.value)
            if problem:
                problems.append(problem)
        tz = self.locale.timezone
        if tz.status == FieldStatus.REQUESTED and isinstance(tz.value, str) and tz.value:
            from morph.runtime.adapters.base import is_iana_timezone

            if not is_iana_timezone(tz.value):
                problems.append(f"locale.timezone {tz.value!r} is not an IANA zone name")
        if problems:
            raise ValueError("; ".join(problems))
        return self


#: Every "<section>.<field>" a profile can carry.
PROFILE_FIELD_PATHS: frozenset[str] = frozenset(
    f"{section}.{name}"
    for section, model in (
        ("os", OSInfo), ("cpu", CPUInfo), ("memory", MemoryInfo), ("locale", LocaleInfo),
        ("filesystem", FilesystemInfo), ("network", NetworkInfo), ("process", ProcessInfo),
    )
    for name in model.model_fields
)
