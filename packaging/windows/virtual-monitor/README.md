# 가상 모니터 드라이버 / Virtual monitor driver

모니터가 없는 윈도우 PC에서 가상 모니터를 켤 때 쓰는 드라이버입니다. 설치 프로그램에서 해당 옵션을 고른 PC에만 설치됩니다.
[Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) 26.12.3 버전의 서명된 파일을 바꾸지 않고 그대로 넣었습니다.
파일이 조금이라도 달라지면 서명이 깨져서 설치되지 않으니 직접 고치지 마세요.

새 버전으로 바꿀 때는 릴리스 페이지에서 `VirtualDisplayDriver-x64.Driver.Only.zip`을 받아 세 파일을 한꺼번에 바꾸고, 아래 값과 `THIRD-PARTY.txt`의 버전도 고쳐 주세요.

---

This driver provides the virtual monitor for Windows PCs that have no monitor on. It is only installed when that option is ticked in the installer.
These are the signed files of [Virtual Display Driver](https://github.com/VirtualDrivers/Virtual-Display-Driver) 26.12.3, unchanged.
Don't edit them: any change breaks the signature, and Windows will refuse to install the driver.

To move to a newer version, download `VirtualDisplayDriver-x64.Driver.Only.zip` from its releases page, replace all three files together, and update the checksums below and the version in `THIRD-PARTY.txt`.

```
2cb2bbf71a3174bc37e5e12be245eb8b767b6b3aac0ab2b36da55ccc61f943b9  MttVDD.inf
ee3501e3120210e16cf198b57cac55b23f4ad41a58f597199d99c47d6a5f5ac8  MttVDD.cat
b0e39e6ea01171f1dca7b047d09100400f40883ce6a4fe1b37eb80ac095d7828  MttVDD.dll
```
