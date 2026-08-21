OmniSpace AI {{VERSION}} — portable build
=========================================

Built from commit {{COMMIT}}.


What is in this zip
-------------------

One executable: {{EXE}}

The user interface is compiled into it and the Visual C++ runtime is statically
linked, so there is nothing to unpack, nothing to install, and no DLLs beside
it. Copy it anywhere and run it.


This is NOT a zero-dependency build
-----------------------------------

The Microsoft Edge WebView2 Runtime must already be present on the machine.
Every pixel of the interface is rendered by it, and this zip does not contain
it and will not install it. If it is missing the application fails at start-up
with a WebView2 error and no window appears.

In practice it is present: on Windows 10 version 1803 (April 2018) and later,
and on Windows 11, the Evergreen WebView2 Runtime is a component of the
operating system and is serviced by Windows Update.

It is not guaranteed on:

  * Windows Server images, where WebView2 is often absent;
  * LTSC, N and other reduced images;
  * machines where the runtime has been removed or blocked by policy.

To supply it yourself, install the Evergreen Runtime from
https://developer.microsoft.com/microsoft-edge/webview2/ , or use the .msi or
the -setup.exe from this same release: both check for the runtime and install
it if it is missing.


Portable does not mean stateless
--------------------------------

The application writes outside its own directory, by design — a scan of a
multi-million-file volume is a database, not something to keep in a zip:

  * scan databases, the location catalog and settings live in
    %LOCALAPPDATA%\dev.omnispace.app
  * the Synthetic API key, if you configure one, is stored in the Windows
    Credential Manager under the current user's account.

Deleting the executable leaves both behind. Remove that folder, and the
credential entry, by hand if you want the machine clean.


Long paths
----------

Scanning is unaffected by the MAX_PATH limit: the scanner addresses every file
in extended-length form. File *operations* — copy, move, rename, recycle — go
through the Windows Shell, which does not accept that form. This build declares
itself long-path aware, which is one of the two things required; the other is
the machine-wide setting

  HKLM\SYSTEM\CurrentControlSet\Control\FileSystem\LongPathsEnabled = 1

which is off by default on Windows and which a portable executable cannot set.
Without it, operations on paths longer than 260 characters fail. Scanning,
reporting and exporting still work.


Elevation
---------

No OmniSpace build ships the privileged helper yet, so operations that need
administrator rights are reported as unavailable rather than attempted. That is
doubly true here: the helper is only ever launched from the application's own
directory, and a portable copy under Downloads, %TEMP%, %LOCALAPPDATA% or a
removable drive is refused outright. See docs/windows-release.md in the
repository.


Updates
-------

Settings has an update check, and it works here -- but installing an update
runs the machine-wide setup executable. Doing that from a portable copy does
not update this folder; it installs OmniSpace AI into C:\Program Files, asks
for administrator rights to do it, and leaves the file you are running
untouched and out of date.

If you are using the portable build on purpose, update it the way you got it:
download the newer portable zip and replace this folder. Your scan data lives
outside it and is picked up again automatically.


Verify what you downloaded
--------------------------

SHA256SUMS.txt in this release lists a hash for every artifact, including this
zip. On Windows:

  Get-FileHash .\<file> -Algorithm SHA256

Compare the result with the matching line. On Linux or macOS:

  sha256sum -c SHA256SUMS.txt


This build is not code signed
-----------------------------

SmartScreen will warn that the publisher is unknown, and may need "More info"
then "Run anyway". That warning is accurate: nothing here proves who built the
file except the checksum above and the commit it names.
