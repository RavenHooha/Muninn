"""Builds the kernel32 shim and writes its export table into it.

The table has to say where each function ended up, and only the linker
knows that. So the linker script leaves sixty-four kilobytes empty at the
front of the image and this fills them in from the symbols the link
actually produced. Nothing has to agree with anything by hand, and
adding a function to the shim is one line in one place.

What goes there is what a Windows library starts with: the headers, the
sections, and an export directory. The kernel reads it, the shim's own
GetProcAddress reads it, and so may a program: Chromium looks ntdll's
functions up in ntdll's own directory rather than asking for them. It was a
table of our own shape until 2026-12-30, and Chromium found nothing in it.
"""
import io
import os
import struct
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
CRATE = os.path.join(ROOT, "userland", "kernel32")
OUT = os.path.join(ROOT, "target", "KERNEL32.SHM")

TOOLS = os.path.expanduser(
    "~/.rustup/toolchains/nightly-x86_64-pc-windows-msvc/lib/rustlib/"
    "x86_64-pc-windows-msvc/bin")
NM = os.path.join(TOOLS, "llvm-nm.exe")
OBJCOPY = os.path.join(TOOLS, "llvm-objcopy.exe")

# Every function the shim provides. Named here so that a typo is a
# build failure rather than an import that silently resolves to
# nothing.
WANTED = [
    "GetStdHandle", "WriteConsoleA", "WriteConsoleW", "NtWriteFile",
    "NtQueryVolumeInformationFile", "RtlNtStatusToDosError", "MultiByteToWideChar", "WideCharToMultiByte",
    "lstrlenW", "wcslen", ("memcpy", "win_memcpy"), ("memmove", "win_memmove"),
    ("memset", "win_memset"), ("memcmp", "win_memcmp"), "GetProcessHeap", "HeapAlloc",
    "HeapReAlloc", "HeapFree", "free", "VirtualAlloc",
    "_set_new_mode", "CreateFileW", "ReadFile", "GetFileSize",
    "CloseHandle", "ExitProcess", "exit", "_exit",
    "_cexit", "_c_exit", "terminate", "GetLastError",
    "SetLastError", "GetCurrentProcess", "GetCurrentThread", "GetCurrentProcessId",
    "GetCurrentThreadId", "IsThreadAFiber", "SetThreadStackGuarantee", "GetModuleHandleA",
    "GetModuleHandleW", "GetModuleHandleExW", "GetProcAddress", "LoadLibraryA",
    "GetCommandLineW", "GetEnvironmentVariableW", "GetCurrentDirectoryW", "FormatMessageW",
    "_configure_narrow_argv", "_initialize_narrow_environment", "_get_initial_narrow_environment", "__p___argc",
    "__p___argv", "__p__commode", "_set_fmode", "_set_app_type",
    # And three more MinGW's startup code asks for before `main`.
    "__p__fmode", "__p__environ", "_set_invalid_parameter_handler",
    "_configthreadlocale", "__setusermatherr", "_initterm", "_initterm_e",
    "_initialize_onexit_table", "_register_onexit_function", "_crt_atexit", "_register_thread_local_exe_atexit_callback",
    "FlsAlloc", "FlsSetValue", "FlsGetValue", "FlsFree",
    "InitializeSListHead", "CreateMutexA", "ReleaseMutex", "WaitForSingleObject",
    "WaitForSingleObjectEx", "WaitOnAddress", "WakeByAddressSingle", "WakeByAddressAll",
    "Sleep", "GetTickCount", "QueryPerformanceCounter", "QueryPerformanceFrequency",
    "GetSystemTimeAsFileTime", "SetUnhandledExceptionFilter", "AddVectoredExceptionHandler", "RtlCaptureContext",
    "RtlLookupFunctionEntry", "RtlVirtualUnwind", "__C_specific_handler", "__CxxFrameHandler3",
    "__CxxFrameHandler4", "muninn_module", "GetExitCodeThread",
    "_CxxThrowException", "__current_exception", "__current_exception_context", "_seh_filter_exe",
    "IMAGE_BASE", "muninn_start", "DLL_TABLE", "DLL_COUNT",
    "muninn_thread", "CreateThread", "ExitThread",
    "CreateProcessA", "GetCommandLineA", "ReadConsoleA", "GetEnvironmentVariableA",
    "WriteFile", "AreFileApisANSI", "CreateDirectoryA", "CreateFileA",
    "CreateFileMappingA", "CreatePipe", "CreateRemoteThread", "CreateToolhelp32Snapshot",
    "DeleteCriticalSection", "DeleteFileA", "DeviceIoControl", "EnterCriticalSection",
    "FlushFileBuffers", "GenerateConsoleCtrlEvent", "GetACP", "GetCPInfo", "GetCPInfoExW",
    "GetConsoleCP", "GetConsoleMode", "GetConsoleOutputCP", "GetConsoleWindow",
    "GetFileAttributesA", "GetFileSizeEx", "GetFileType", "GetNumberOfConsoleInputEvents",
    "GetOEMCP", "GetProcessAffinityMask", "GetProcessId", "GlobalFree",
    "InitializeCriticalSection", "InitializeCriticalSectionAndSpinCount", "IsDBCSLeadByteEx", "IsValidCodePage",
    "IsWow64Process", "IsWow64Process2", "LeaveCriticalSection", "LocalFree", "LockFileEx",
    "MapViewOfFile", "OpenProcess", "PeekNamedPipe", "ReadProcessMemory",
    "NtSuspendProcess", "NtResumeProcess", "GetVolumeInformationByHandleW",
    "RemoveDirectoryA", "SetConsoleCP", "SetConsoleCtrlHandler", "SetConsoleMode",
    "SetConsoleOutputCP", "TryEnterCriticalSection", "UnmapViewOfFile", "_execute_onexit_table",
    "_seh_filter_dll", "__std_type_info_destroy_list", "DisableThreadLibraryCalls", "__shim_end",
    "NtReadFile", "SetFilePointerEx", "GetFullPathNameW", "GetFileInformationByHandle",
    "GetFileInformationByHandleEx", "SetFileInformationByHandle", "SetFileTime", "FindFirstFileA",
    "FindNextFileA", "FindClose", "GetConsoleScreenBufferInfo", "SetConsoleTextAttribute",
    "SetConsoleCursorPosition", "SetConsoleScreenBufferSize", "SetConsoleActiveScreenBuffer", "CreateConsoleScreenBuffer",
    "FillConsoleOutputCharacterA", "FillConsoleOutputAttribute", "GetConsoleTitleA", "SetConsoleTitleA",
    "PeekConsoleInputW", "ReadConsoleInputA", "ReadConsoleInputW", "GetVersionExA",
    "GetSystemInfo", "GetModuleFileNameA", "GetFullPathNameA", "GetSystemDirectoryA",
    "GetLogicalDrives", "GetDriveTypeA", "GetDiskFreeSpaceExA", "GetDiskFreeSpaceExW",
    "GetVolumeInformationA", "GetVolumeInformationW", "FindFirstVolumeA", "FindFirstVolumeW",
    "FindNextVolumeA", "FindNextVolumeW", "FindVolumeClose", "GetVolumeNameForVolumeMountPointA",
    "GetVolumePathNamesForVolumeNameA", "MoveFileExA", "MoveFileA", "SetEndOfFile",
    "SetFilePointer", "SetFileAttributesA", "GetFileAttributesExA", "GetCompressedFileSizeA",
    "FileTimeToSystemTime", "GetProcessTimes", "GetExitCodeProcess", "TerminateProcess",
    "DuplicateHandle", "SetHandleInformation", "SetErrorMode", "SleepEx",
    "FormatMessageA", "LoadLibraryExA", "TlsAlloc", "TlsGetValue",
    "TlsSetValue", "TlsFree", "VirtualProtect", "VirtualQuery",
    # The address space, the heap, file mappings and what the machine
    # says about its memory (mem.rs, heap.rs), 2026-12-23.
    "VirtualAllocEx", "VirtualFreeEx", "VirtualProtectEx", "VirtualQueryEx",
    "VirtualLock", "VirtualUnlock", "GetLargePageMinimum", "GetWriteWatch",
    "ResetWriteWatch", "HeapCreate", "HeapDestroy", "HeapValidate",
    "HeapCompact", "HeapLock", "HeapUnlock", "HeapSetInformation",
    "HeapQueryInformation", "GetProcessHeaps", "HeapWalk", "RtlAllocateHeap",
    "RtlFreeHeap", "RtlReAllocateHeap", "RtlSizeHeap", "CreateFileMappingW",
    "MapViewOfFileEx", "FlushViewOfFile", "GetNativeSystemInfo", "GlobalMemoryStatusEx",
    "GetPhysicallyInstalledSystemMemory", "K32GetProcessMemoryInfo", "RemoveVectoredExceptionHandler",
    "CreateEventA", "ResetEvent", "SetEvent", "WaitForMultipleObjects",
    "UnlockFile", "SetSystemTime", "SetEnvironmentVariableA", "ReadDirectoryChangesW",
    "Process32First", "Process32Next", "CreateNamedPipeA",
    "OpenFileMappingA", "OpenFileMappingW",
    "VirtualFree",
    "muninn_window", "muninn_gpu",
    "muninn_input", "muninn_log",
    "muninn_net_event",
    "SwitchToThread",
    "muninn_glyph",
    "muninn_writable",
    "muninn_dispatch",
    "RtlRestoreContext",
    "RtlUnwindEx",
    "RaiseException",
    # What PuTTY asked for, 2026-12-21.
    "Beep", "ClearCommBreak", "CompareStringW", "ConnectNamedPipe",
    "EncodePointer", "EnumSystemLocalesW", "FindFirstFileExW", "FindFirstFileW",
    "FindNextFileW", "FindResourceA", "FreeEnvironmentStringsW", "FreeLibrary",
    "GetCommState", "GetCurrentDirectoryA", "GetDateFormatW", "GetEnvironmentStringsW",
    "GetLocalTime", "GetLocaleInfoA", "GetLocaleInfoW", "GetModuleFileNameW",
    "GetOverlappedResult", "GetStartupInfoW", "GetStringTypeW", "GetTempPathA",
    "GetThreadTimes", "GetTimeFormatW", "GetTimeZoneInformation", "GetUserDefaultLCID",
    "GetWindowsDirectoryA", "GlobalAlloc", "GlobalLock", "GlobalMemoryStatus",
    "GlobalUnlock", "HeapSize", "IsDebuggerPresent", "IsProcessorFeaturePresent",
    "IsValidLocale", "LCMapStringW", "LoadLibraryExW", "LoadResource",
    "LocalAlloc", "LocalFileTimeToFileTime", "LockResource", "MulDiv",
    "OutputDebugStringW", "ReadConsoleW", "RtlPcToFileHeader", "RtlUnwind",
    "SetCommBreak", "SetCommState", "SetCommTimeouts", "SetCurrentDirectoryA",
    "SetCurrentDirectoryW", "SetEnvironmentVariableW", "SetStdHandle", "SizeofResource",
    "UnhandledExceptionFilter", "WaitNamedPipeA",
    "InitializeCriticalSectionEx", "LCMapStringEx", "LocaleNameToLCID", "LoadLibraryW", "SetDllDirectoryW", "SetDllDirectoryA", "GetDllDirectoryW", "SetDefaultDllDirectories",
    # The locks and waitable objects DXVK uses, 2026-12-22 (sync.rs).
    "InitializeSRWLock", "TryAcquireSRWLockExclusive",
    "AcquireSRWLockExclusive", "ReleaseSRWLockExclusive",
    "TryAcquireSRWLockShared", "AcquireSRWLockShared",
    "ReleaseSRWLockShared", "InitializeConditionVariable",
    "SleepConditionVariableSRW", "SleepConditionVariableCS",
    "WakeConditionVariable", "WakeAllConditionVariable",
    "WaitForMultipleObjectsEx", "CreateEventW", "CreateEventExW",
    "CreateSemaphoreA", "CreateSemaphoreW", "CreateSemaphoreExW",
    "ReleaseSemaphore", "CreateMutexW",
    # And the rest of what DXVK imports, plus the ntdll name that
    # resolves here by name (wanted_by_dxvk.rs). setupapi and version
    # are their own libraries now.
    "GetModuleHandleExA", "GetTickCount64", "GetThreadPriority",
    "SetThreadPriority", "ResumeThread", "SuspendThread", "TerminateThread",
    "GetThreadContext", "SetThreadContext", "SetProcessAffinityMask",
    "InitializeContext", "InitializeContext2", "CopyContext", "GetEnabledXStateFeatures",
    "RtlGetEnabledExtendedFeatures",
    "LocateXStateFeature", "GetXStateFeaturesMask", "SetXStateFeaturesMask", "CreateRemoteThreadEx",
    "ProcessIdToSessionId", "OutputDebugStringA", "CreateDirectoryW",
    "DeleteFileW", "GetTempPathW", "GetTempFileNameW",
    "RtlDllShutdownInProgress",
    # DXVK's logger, which writes to the boot log through this rather
    # than appending to a file on the stick a line at a time.
    "__wine_dbg_output",
    # What DXVK looks up with GetProcAddress at start and was not
    # finding (the hardware boot of 2026-12-22).
    "GetHandleInformation", "GetSystemTimePreciseAsFileTime",
    "SetThreadDescription", "GetThreadDescription",
    # The locale by name and dates as text (nls.rs), the application
    # model (appmodel.rs), and Winsock's asynchronous replies - what
    # Unity's runtime looked up and did not find, 2026-12-23.
    "GetDateFormatEx", "GetTimeFormatEx", "EnumSystemLocalesEx", "IsValidLocaleName",
    "LCIDToLocaleName", "GetSystemDefaultLocaleName", "ResolveLocaleName", "GetNLSVersionEx",
    "GetCurrentPackageFullName", "GetCurrentPackageFamilyName", "GetCurrentPackagePath",
    "GetCurrentPackageId", "GetCurrentPackageInfo", "GetCurrentApplicationUserModelId",
    "GetPackageFullName", "GetPackageFamilyName", "GetApplicationUserModelId",
    "GetPackageFullNameFromToken", "GetPackageFamilyNameFromToken",
    "GetApplicationUserModelIdFromToken", "AppPolicyGetLifecycleManagement",
    "AppPolicyGetWindowingModel", "AppPolicyGetMediaFoundationCodecLoading",
    "AppPolicyGetClrCompat", "AppPolicyGetThreadInitializationType",
    "AppPolicyGetShowDeveloperDiagnostic", "AppPolicyGetProcessTerminationMethod",
    "AppPolicyGetCreateFileAccess", "VerifyPackageFullName", "VerifyPackageFamilyName",
    "VerifyApplicationUserModelId", "VerifyPackageRelativeApplicationId",
    "PackageFamilyNameFromFullName", "PackageNameAndPublisherIdFromFamilyName",
    "FormatApplicationUserModelId", "ParseApplicationUserModelId", "GetPackagePathByFullName",
    "GetStagedPackagePathByFullName", "OpenPackageInfoByFullName",
    "OpenPackageInfoByFullNameForUser", "ClosePackageInfo", "GetPackagesByPackageFamily",
    "FindPackagesByPackageFamily",
    "muninn_net_reply", "muninn_net_cancel",
    # The wide file calls a Unity player makes (files.rs), 2026-12-23.
    "GetFileAttributesW", "GetFileAttributesExW", "RemoveDirectoryW",
    "MoveFileExW", "MoveFileW",
    # What a Unity player imports from kernel32 and looks up at start
    # (wanted_by_unity.rs; timers and named objects in sync.rs), 2026-12-23.
    "SystemTimeToFileTime", "GetSystemTime", "SystemTimeToTzSpecificLocalTime", "GetVersionExW", "RtlGetVersion", "RtlGetDeviceFamilyInfoEnum",
    "VerSetConditionMask", "VerifyVersionInfoW", "RtlVerifyVersionInfo", "GetLocaleInfoEx", "GetUserDefaultLocaleName", "CompareStringEx",
    "InterlockedPushEntrySList", "InterlockedPopEntrySList", "InterlockedFlushSList", "QueryDepthSList", "InitOnceBeginInitialize", "InitOnceComplete",
    "InitOnceExecuteOnce", "FlsGetValue2", "GetTempPath2W", "GetWindowsDirectoryW", "GetSystemWindowsDirectoryA", "GetSystemWindowsDirectoryW", "ExpandEnvironmentStringsW", "GetComputerNameW",
    "GetComputerNameA", "GetComputerNameExW", "GetComputerNameExA", "ReadFileEx", "WriteFileEx",
    "NtQueryInformationProcess", "ZwQueryInformationProcess", "NtQueryInformationThread", "ZwQueryInformationThread",
    "NtQuerySystemInformation", "ZwQuerySystemInformation",
    "GetDriveTypeW", "GetSystemPowerStatus", "GetLogicalProcessorInformationEx", "SetThreadAffinityMask", "OpenThread", "Thread32First",
    "Thread32Next", "AttachConsole", "DebugBreak", "DecodePointer", "GetErrorMode", "GetStartupInfoA",
    "FreeLibraryAndExitThread", "InitializeProcThreadAttributeList", "UpdateProcThreadAttribute", "DeleteProcThreadAttributeList", "CreateProcessW", "CopyFileW",
    "ReplaceFileW", "SetFileAttributesW", "CancelIo", "CancelIoEx", "RtlCaptureStackBackTrace", "OpenEventW",
    # What GameAssembly.dll asks of the file layer.
    "CopyFileExW", "CopyFile2", "GetLongPathNameW", "DeleteVolumeMountPointW",
    "OpenSemaphoreW", "CreateMutexExW", "OpenMutexW", "CreateWaitableTimerExW", "CreateWaitableTimerW", "CreateWaitableTimerA",
    "SetWaitableTimer", "CancelWaitableTimer",
    # APCs and alertable waits (apc.rs), completion ports and the IoRing refusal
    # (iocp.rs), the thread pool (threadpool.rs), and what GameAssembly.dll and
    # dstoragecore.dll import or look up (wanted_by_game.rs), 2026-12-23.
    "QueueUserAPC", "QueueUserAPC2", "SignalObjectAndWait", "muninn_iocp_complete", "muninn_iocp_complete_late",
    "CreateIoCompletionPort", "PostQueuedCompletionStatus", "GetQueuedCompletionStatus",
    "GetQueuedCompletionStatusEx", "SetFileCompletionNotificationModes",
    "QueryIoRingCapabilities", "IsIoRingOpSupported", "CreateIoRing", "GetIoRingInfo",
    "SubmitIoRing", "CloseIoRing", "PopIoRingCompletion", "SetIoRingCompletionEvent",
    "BuildIoRingCancelRequest", "BuildIoRingReadFile", "BuildIoRingRegisterFileHandles",
    "BuildIoRingRegisterBuffers", "CreateThreadpoolCleanupGroup",
    "CloseThreadpoolCleanupGroupMembers", "CloseThreadpoolCleanupGroup", "CreateThreadpool",
    "CloseThreadpool", "SetThreadpoolThreadMaximum", "SetThreadpoolThreadMinimum",
    "SetThreadpoolStackInformation", "CreateThreadpoolWork", "SubmitThreadpoolWork",
    "WaitForThreadpoolWorkCallbacks", "CloseThreadpoolWork", "TrySubmitThreadpoolCallback",
    "QueueUserWorkItem", "SetEventWhenCallbackReturns", "ReleaseSemaphoreWhenCallbackReturns",
    "ReleaseMutexWhenCallbackReturns", "LeaveCriticalSectionWhenCallbackReturns",
    "FreeLibraryWhenCallbackReturns", "CallbackMayRunLong",
    "DisassociateCurrentThreadFromCallback", "CreateThreadpoolTimer", "SetThreadpoolTimerEx",
    "SetThreadpoolTimer", "IsThreadpoolTimerSet", "WaitForThreadpoolTimerCallbacks",
    "CloseThreadpoolTimer", "CreateThreadpoolWait", "SetThreadpoolWaitEx", "SetThreadpoolWait",
    "WaitForThreadpoolWaitCallbacks", "CloseThreadpoolWait", "CreateThreadpoolIo",
    "StartThreadpoolIo", "CancelThreadpoolIo", "WaitForThreadpoolIoCallbacks",
    "CloseThreadpoolIo", "K32EnumProcessModules", "K32EnumProcessModulesEx",
    "K32GetModuleInformation", "K32GetModuleBaseNameW", "K32GetModuleBaseNameA",
    "K32GetModuleFileNameExW", "K32GetModuleFileNameExA", "QueryFullProcessImageNameW",
    "QueryFullProcessImageNameA", "GetFileMUIPath", "SetThreadErrorMode", "GetThreadErrorMode",
    "LocalReAlloc", "GlobalReAlloc", "RaiseFailFastException", "GetThreadLocale",
    "SetThreadLocale", "GetVersion", "GetSystemTimes", "GetDynamicTimeZoneInformation",
    "GetTimeZoneInformationForYear", "RtlInitAnsiString", "RtlInitUnicodeString",
    "RtlAnsiStringToUnicodeString", "RtlUnicodeStringToAnsiString", "RtlFreeUnicodeString",
    "RtlFreeAnsiString", "ApiSetQueryApiSetPresence", "ApiSetQueryApiSetPresenceEx",
    # Chromium's (wanted_by_chromium.rs, ntkeys.rs).
    "QueryThreadCycleTime", "QueryProcessCycleTime", "GetCurrentThreadStackLimits", "GetThreadId", "GetProcessIdOfThread",
    "CreateJobObjectW", "CreateJobObjectA", "OpenJobObjectW", "AssignProcessToJobObject", "TerminateJobObject",
    "IsProcessInJob", "SetInformationJobObject", "QueryInformationJobObject", "CompareObjectHandles",
    "QueryUnbiasedInterruptTime", "QueryUnbiasedInterruptTimePrecise", "QueryInterruptTimePrecise",
    "lstrlenA", "GetSystemDefaultLCID", "GetCurrentProcessorNumberEx", "timeGetTime",
    "timeGetSystemTime", "timeGetDevCaps", "timeBeginPeriod", "timeEndPeriod",
    "GetThreadPriorityBoost", "SetThreadPriorityBoost", "SetThreadInformation", "GetThreadGroupAffinity",
    "GetActiveProcessorCount", "GetMaximumProcessorCount", "GetMaximumProcessorGroupCount", "GetCurrentProcessorNumber",
    "GetLogicalProcessorInformation", "SetPriorityClass", "GetPriorityClass", "SetProcessInformation",
    "GetProcessInformation", "GetProcessMitigationPolicy", "SetProcessMitigationPolicy", "SetProcessShutdownParameters",
    "GetProcessHandleCount", "CheckRemoteDebuggerPresent", "Process32FirstW", "Process32NextW",
    "Module32FirstW", "Module32NextW", "WTSGetActiveConsoleSessionId", "WerRegisterRuntimeExceptionModule",
    "WriteProcessMemory", "DiscardVirtualMemory", "PrefetchVirtualMemory", "GlobalSize",
    "K32GetPerformanceInfo", "K32QueryWorkingSetEx", "K32GetMappedFileNameW", "RtlAddFunctionTable",
    "SetEnvironmentStringsW", "GetEnvironmentStringsA", "GetEnvironmentStrings", "FreeEnvironmentStringsA",
    "ExpandEnvironmentStringsA", "RtlDeleteFunctionTable", "RtlAddGrowableFunctionTable", "RtlGrowFunctionTable",
    "RtlDeleteGrowableFunctionTable", "GetFirmwareType", "GetSystemFirmwareTable", "GetProductInfo",
    "PowerCreateRequest", "PowerSetRequest", "PowerClearRequest", "SetThreadExecutionState",
    "AllocConsole", "FreeConsole", "GetConsoleDisplayMode", "ClearCommError",
    "EscapeCommFunction", "GetCommModemStatus", "PurgeComm", "GetFileTime",
    "GetFinalPathNameByHandleW", "GetShortPathNameW", "GetSystemDirectoryW", "GetTempFileNameA",
    "FindFirstFileExA", "CreateHardLinkW", "UnlockFileEx", "GetVolumePathNameW",
    "GetVolumeNameForVolumeMountPointW", "GetVolumePathNamesForVolumeNameW", "QueryDosDeviceW", "GetPrivateProfileStringW",
    "FileTimeToLocalFileTime", "FindResourceW", "EnumResourceNamesW", "GetUserDefaultLangID",
    "GetUserDefaultUILanguage", "GetUserPreferredUILanguages", "GetThreadPreferredUILanguages", "GetUserGeoID",
    "GetGeoInfoW", "CompareStringOrdinal", "lstrcmpW", "lstrcmpiW",
    "lstrcmpiA", "FoldStringW", "GetNumberFormatEx", "GetCurrencyFormatEx",
    "RegisterWaitForSingleObject", "UnregisterWaitEx", "UnregisterWait", "NtOpenKeyEx",
    "NtCreateKey", "NtDeleteKey", "NtQueryValueKey", "NtSetValueKey",
    "NtClose", "NtQueryObject", "NtQuerySection",
    "NtMapViewOfSection", "NtUnmapViewOfSection", "RtlFormatCurrentUserKeyPath", "RtlGetLastNtStatus",
    # Pipes by name (pipes.rs), 2026-12-29.
    "CreateNamedPipeW", "DisconnectNamedPipe", "WaitNamedPipeW",
    "GetNamedPipeInfo", "GetNamedPipeHandleStateW", "SetNamedPipeHandleState",
    "GetNamedPipeClientProcessId", "GetNamedPipeServerProcessId", "TransactNamedPipe",
    "TzSpecificLocalTimeToSystemTime",
    # A socket's completion-port association ends with it (ws2_32's closesocket).
    "muninn_iocp_forget",
    # What VLC's libraries import (userland/kernel32/src/wanted_by_vlc.rs),
    # and the timer queue beside the thread pool's timers.
    "CreateTimerQueue", "CreateTimerQueueTimer", "ChangeTimerQueueTimer", "DeleteTimerQueueTimer",
    "DeleteTimerQueueEx", "DeleteTimerQueue", "EnumResourceLanguagesW", "EnumResourceLanguagesA",
    "EnumSystemLocalesA", "IsDBCSLeadByte", "GetProcessWorkingSetSize", "GetSystemTimeAdjustment",
    "SetConsoleTitleW", "SearchPathW", "SearchPathA",
]

TABLE_SIZE = 0x20000  # must match link.ld
# Where in those bytes kernelbase's own headers start: a second front,
# for the handle a program is given when it asks for kernelbase by name.
KERNELBASE = 0x10000
PAGE = 0x1000
R, W, X = 0x4000_0000, 0x8000_0000, 0x2000_0000
CODE, DATA = 0x20, 0x40
HOMES = os.path.join(ROOT, "tools", "shimhomes.txt")
# In the DOS header's reserved words: where the byte for each name is.
HOMES_AT = 0x28


def homes(wanted):
    """Which of Windows' libraries exports each name, as tools/shimhomes.py
    read it off them: bit 0 kernel32, bit 1 kernelbase, bit 2 ntdll. A
    name that is none of theirs is answered under any of the three.
    """
    known = {}
    for line in io.open(HOMES, encoding="ascii"):
        name, letters = line.split()
        known[name] = 7 if letters == "-" else sum(1 << "kbn".index(c) for c in letters)
    missing = [name for name, _ in wanted if name not in known]
    if missing:
        sys.exit("tools/shimhomes.txt does not say which of Windows' libraries exports "
                 f"{', '.join(missing)}: run tools/shimhomes.py")
    return known


def headers(out, at, name, exports, sections, image_base, image_end, code, data_size):
    """A library's headers at `at` in the front, and its export directory
    a page further on: what a module handle is the address of. Every
    offset in them is from `at`; `exports` are (name, address - base of
    the front) pairs, and so are the sections' places.

    Returns where the directory's bytes end.
    """
    # Sorted by their bytes, which a reader is entitled to search by halves.
    exports = sorted(exports)
    n = len(exports)
    directory = at + PAGE
    functions = directory + 40
    name_list = functions + 4 * n
    ordinals = name_list + 4 * n
    end = ordinals + 2 * n
    texts = []
    for text in [name] + [t for t, _ in exports]:
        texts.append(end)
        end += len(text) + 1
    struct.pack_into("<IIHHIIIIIII", out, directory, 0, 0, 0, 0, texts[0] - at, 1, n, n,
                     functions - at, name_list - at, ordinals - at)
    out[texts[0]:texts[0] + len(name)] = name
    for i, (text, rva) in enumerate(exports):
        struct.pack_into("<I", out, functions + 4 * i, rva - at)
        struct.pack_into("<I", out, name_list + 4 * i, texts[i + 1] - at)
        struct.pack_into("<H", out, ordinals + 2 * i, i)
        out[texts[i + 1]:texts[i + 1] + len(text)] = text

    sections = [(b".edata", directory, end - directory, end - directory, DATA | R)] + sections
    out[at:at + 2] = b"MZ"
    pe = at + 0x80
    struct.pack_into("<I", out, at + 0x3C, 0x80)
    # A library, for 64 bits, that is where it was linked for and stays there.
    struct.pack_into("<4sHHIIIHH", out, pe, b"PE\0\0", 0x8664, len(sections), 0, 0, 0, 240, 0x2023)
    opt = pe + 24
    struct.pack_into("<HBBIIIIIQIIHHHHHHIIIIHHQQQQII", out, opt, 0x20B, 14, 0, code[1],
                     data_size, 0, 0, code[0] - at, image_base + at, PAGE, PAGE, 10, 0, 10, 0, 10, 0, 0,
                     (image_end - at + PAGE - 1) & -PAGE, PAGE, 0, 3, 0x100, 0x100000, 0x1000, 0x100000, 0x1000, 0, 16)
    struct.pack_into("<II", out, opt + 112, directory - at, end - directory)
    for i, (label, rva, size, held, may) in enumerate(sections):
        struct.pack_into("<8sIIIIIIHHI", out, opt + 240 + 40 * i, label, size, rva - at, held, rva - at, 0, 0, 0, 0, may)
    return end


def front(symbols, wanted, base, file_size):
    """The image's first TABLE_SIZE bytes: what a Windows library starts
    with, twice. Offsets in the file are addresses in memory: the image
    is laid out flat.

    At the base are the headers the kernel reads, and a program that
    asked for kernel32 or ntdll: every name the shim has, whichever of
    Windows' libraries it is the export of, because the kernel binds a
    program's imports from all three against this one directory. After
    the names is a byte for each, in the directory's order, saying which
    of Windows' libraries do export it; the shim's `GetProcAddress` reads
    it, and does not answer kernel32 with a name only kernelbase has.

    At KERNELBASE are headers of kernelbase's own, with only its names:
    the address a program is given for kernelbase, which is then a
    library in its own right to whoever reads its headers.
    """
    out = bytearray(TABLE_SIZE)
    home = homes(wanted)
    every = [(n.encode(), symbols[sym] - base) for n, sym in wanted]
    rodata, data, end = (symbols[s] - base for s in ("__shim_rodata", "__shim_data", "__shim_end"))
    # Name, where, how long in memory, how long in the file, what it may do.
    body = [
        (b".text", TABLE_SIZE, rodata - TABLE_SIZE, rodata - TABLE_SIZE, CODE | R | X),
        (b".rdata", rodata, data - rodata, data - rodata, DATA | R),
        (b".data", data, end - data, file_size - data, DATA | R | W),
    ]
    code = (TABLE_SIZE, rodata - TABLE_SIZE)

    theirs = [(text, rva) for text, rva in every if home[text.decode()] & 2]
    theirs_end = headers(out, KERNELBASE, b"KERNELBASE.dll", theirs, body, base, end, code, end - rodata)
    if theirs_end > TABLE_SIZE:
        sys.exit(f"kernelbase's {len(theirs)} exports end at {theirs_end:#x}, link.ld reserves {TABLE_SIZE:#x}")

    # kernelbase's front is part of this image, and is to be read.
    view = (b".kbase", KERNELBASE, theirs_end - KERNELBASE, theirs_end - KERNELBASE, DATA | R)
    at = headers(out, 0, b"KERNEL32.dll", every, [view] + body, base, end, code, end - rodata)
    for i, (text, _) in enumerate(sorted(every)):
        out[at + i] = home[text.decode()]
    struct.pack_into("<I", out, HOMES_AT, at)
    if at + len(every) > KERNELBASE:
        sys.exit(f"{len(every)} exports need {at + len(every):#x} bytes, and kernelbase's front starts at {KERNELBASE:#x}")
    # The directory's section holds the bytes too.
    opt = 0x80 + 24
    struct.pack_into("<II", out, opt + 240 + 8, at + len(every) - PAGE, PAGE)
    struct.pack_into("<I", out, opt + 240 + 16, at + len(every) - PAGE)
    return out


def agree_on_the_names():
    """Every export is named in three places, and all three must agree.

    The function is defined in the crate's source; the linker is told
    to keep it with `--undefined=` in `.cargo/config.toml`, because a
    bare-metal ELF keeps only what is reachable and nothing in the shim
    reaches its own exports; and `WANTED` above puts it in the table
    the kernel resolves against. A name in one place and not another
    is an import that resolves to nothing, discovered at run time by a
    jump to a small number. So the build refuses first, and says which
    list is short.
    """
    import re
    import glob

    defined = set()
    for path in glob.glob(os.path.join(CRATE, "src", "**", "*.rs"),
                          recursive=True):
        text = io.open(path, encoding="utf-8").read()
        defined.update(re.findall(
            r'pub\s+(?:unsafe\s+)?extern\s+"(?:win64|C|system|cdecl|sysv64)"\s+fn\s+'
            r'([A-Za-z_][A-Za-z0-9_]*)', text))
        # Data the kernel reads directly, and labels defined in
        # assembly, are exports too.
        defined.update(re.findall(
            r'pub\s+static\s+(?:mut\s+)?([A-Za-z_][A-Za-z0-9_]*)', text))
        defined.update(re.findall(
            r'\.glob(?:a)?l\s+([A-Za-z_][A-Za-z0-9_]*)', text))
        defined.update(re.findall(
            r'^\s*([A-Za-z_][A-Za-z0-9_]*):\s*$', text, re.M))
    # And what the linker script itself places.
    script = io.open(os.path.join(CRATE, "link.ld"), encoding="utf-8").read()
    defined.update(re.findall(
        r'(?:PROVIDE\s*\(\s*)?([A-Za-z_][A-Za-z0-9_]*)\s*=', script))

    config = io.open(os.path.join(CRATE, ".cargo", "config.toml"),
                     encoding="utf-8").read()
    kept = set(re.findall(r'--undefined=([A-Za-z_][A-Za-z0-9_]*)', config))

    wanted = [(w, w) if isinstance(w, str) else w for w in WANTED]
    trouble = []
    for name, symbol in wanted:
        if symbol not in defined:
            trouble.append(f"{symbol}: in WANTED, not defined in the source")
        if symbol not in kept:
            trouble.append(f"{symbol}: in WANTED, not kept by "
                           f"--undefined= in .cargo/config.toml")
    if trouble:
        sys.exit("the shim's names disagree:\n  " + "\n  ".join(trouble))


def main():
    # cargo does not know link.ld exists, so a change to the space it
    # reserves for the table does not trigger a relink - and the table
    # then gets written over the first page of code, which resolves
    # perfectly and faults the moment anything is called. Touching the
    # source every time costs a rebuild of one small crate.
    src = os.path.join(CRATE, "src", "main.rs")
    os.utime(src, None)

    agree_on_the_names()

    r = subprocess.run(["cargo", "+nightly", "build", "--release"], cwd=CRATE)
    if r.returncode != 0:
        sys.exit("the shim did not build")
    elf = os.path.join(CRATE, "target", "x86_64-unknown-none",
                       "release", "kernel32")

    out = subprocess.run([NM, elf], capture_output=True, text=True).stdout
    symbols = {}
    for line in out.splitlines():
        parts = line.split()
        if len(parts) == 3:
            symbols[parts[2]] = int(parts[0], 16)

    # An entry is either a name, or the name a program imports paired
    # with the symbol that implements it - the two differ where Rust
    # reserves a name for its own use.
    wanted = [(w, w) if isinstance(w, str) else w for w in WANTED]

    missing = [sym for _, sym in wanted if sym not in symbols]
    if missing:
        sys.exit(f"the shim does not export: {', '.join(missing)}")
    for mark in ("__shim_table", "__shim_rodata", "__shim_data", "__shim_end"):
        if mark not in symbols:
            sys.exit(f"link.ld does not say where {mark} is")

    flat = os.path.join(ROOT, "target", "kernel32.bin")
    subprocess.run([OBJCOPY, "-O", "binary", elf, flat], check=True)

    # objcopy lays the image out from the lowest *section*, and the
    # space link.ld reserves for the table is not a section - it is a
    # hole. So the flat file starts at the code, and the table bytes
    # go in front of it to put file offset zero back at the base.
    # Without this the table is written over the first instructions and
    # the first call into the shim executes it.
    image = bytearray(b"\0" * TABLE_SIZE) + bytearray(io.open(flat, "rb").read())

    base = symbols["__shim_table"]
    first = min(symbols[sym] for _, sym in wanted)
    if first < base + TABLE_SIZE:
        sys.exit(f"a function at {first:#x} is inside the table space at {base:#x}")

    image[:TABLE_SIZE] = front(symbols, wanted, base, len(image))
    io.open(OUT, "wb").write(image)
    extent = symbols["__shim_end"] - base
    if extent > len(image):
        print(f"  (and {extent - len(image)} bytes of zero-initialised state "
              f"past the end of the file, which the loader has to make room for)")
    print(f"{OUT}: {len(wanted)} exports, {len(image)} bytes, based at {base:#x}")


if __name__ == "__main__":
    main()
