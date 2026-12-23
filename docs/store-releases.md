# Store versions and provenance

The Store's application page can browse up to eight recent GitHub releases from the
app's repository. A selectable release needs a compatible asset with its published
GitHub SHA-256 digest. The Store resolves the release's actual Git tag to a full
commit, including annotated tags, and checks the ref again before installing. It
checks asset length and SHA-256 before committing installation. The existing Get
and Update routes continue to support older releases without published digests
and Python source fallback.

Last Store install records the repository, release tag (or source fallback), source
commit when available, artifact length and digest. The Store marks the receipt pending
before it commits an installation, then stores and reopens the new receipt. If the
receipt cannot be committed, the Store reports that source details are unavailable.
Canceling confirmation or rejecting an invalid download before commit keeps the previous
receipt. After a possibly mutating request, the receipt remains unavailable if the
Store cannot verify completion. The receipt is local and belongs
to the Store; if something else installs the same package, the record is still only
the last installation performed by Store. The Store makes a GitHub release and
source association visible. This is integrity and provenance metadata from the
publisher, rather than a proof that a compiled binary was reproducibly built from
its tagged source or independently reviewed.

## Apps that require a fresh install

An optional GitHub release asset called `violet-install.json` can restrict updates
of an app whose installed executable or format is bound to credentials. For example:

```json
{
  "schema": 1,
  "package": "example",
  "update_policy": "fresh-install-only",
  "artifact_sha256": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
}
```

Publish the descriptor in the same release as the selected ELF or VBDL asset and
replace the example digest with that artifact's actual SHA-256. Both the descriptor
and artifact must have the GitHub-provided published digests. The policy names the
derived package ID, and currently applies to one artifact digest. A mismatching,
missing, or invalid policy referenced by a release fails the installation.

The Store blocks a replacement when the selected policy requires fresh installation.
It also records a package update guard before the install commits and keeps it
until the package has been removed through Store or a new unprotected installation
takes an empty slot. The UI suppresses protected update actions. The existing
consent, VBDL chunk transaction and installation service remain responsible for
installation. Updates made by another installer require the same safeguards there;
this descriptor does not implement executable-bound key migration. Removing an
app through Store removes its app data.
