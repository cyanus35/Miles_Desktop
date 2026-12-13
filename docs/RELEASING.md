# 릴리스 만들기 / Releasing

새 버전을 낼 때 따라가는 순서입니다.

## 처음 한 번만

```powershell
winget install Rustlang.Rustup NASM.NASM JRSoftware.InnoSetup GitHub.cli
gh auth login
```

## 순서

1. `Cargo.toml`의 `version`을 올리고, `CHANGELOG.md`에 바뀐 점을 적습니다.
2. 브랜치에서 작업한 뒤 PR로 `main`에 합칩니다.

   ```powershell
   git switch -c release/vX.Y.Z
   cargo test --workspace
   git commit -am "Release vX.Y.Z"
   git push -u origin release/vX.Y.Z
   gh pr create --fill
   ```

3. 합친 다음 `main`에서 릴리스 파일을 만듭니다. `release\` 폴더에 설치 파일, 포터블 zip, `SHA256SUMS.txt`가 생깁니다.

   ```powershell
   git switch main; git pull
   powershell -ExecutionPolicy Bypass -File packaging\build-release.ps1
   ```

4. 설치, 업데이트, 제거와 포터블 실행을 한 번씩 해 보고, 다른 기기와 실제로 연결해 봅니다.
5. 태그를 달고 GitHub 릴리스를 만듭니다.

   ```powershell
   git tag -a vX.Y.Z -m "Miles Desktop X.Y.Z"
   git push origin vX.Y.Z
   gh release create vX.Y.Z release\*.exe release\*.zip release\SHA256SUMS.txt --title "Miles Desktop X.Y.Z" --notes-file notes.md
   ```

## 알아 둘 것

- 실행 파일은 코드 서명을 하지 않아서, 처음 실행할 때 SmartScreen 경고가 뜹니다.
- 맥용 실행 파일은 서명과 공증을 할 수 있을 때까지 올리지 않습니다.
- 접속 키가 들어 있는 `*.conf`, `devices.json`, 로그 파일은 `.gitignore`로 빠져 있습니다. 그래도 커밋하기 전에 `git status`로 한 번 확인하세요.

---

The steps for shipping a new version.

1. One-time setup: install Rust, NASM, Inno Setup 6 and the GitHub CLI (see above), then `gh auth login`.
2. Bump `version` in `Cargo.toml` and add the changes to `CHANGELOG.md`.
3. Work on a branch and merge it into `main` through a pull request.
4. From `main`, run `packaging\build-release.ps1`. It puts the installer, the portable zip and `SHA256SUMS.txt` in `release\`.
5. Try installing, updating, uninstalling and the portable build, and make a real connection to another device.
6. Tag the commit and publish with `gh release create` (see above).

The executables aren't code-signed, so SmartScreen warns on first launch. Mac builds won't be published until they can be signed and notarized.
Access keys (`*.conf`), `devices.json` and logs are git-ignored, but check `git status` before you commit anyway.
