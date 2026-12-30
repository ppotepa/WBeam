# Security

Please report a vulnerability privately: on GitHub open the **Security** tab of this repository and choose
**Report a vulnerability**. Do not open a public issue for it. Only the newest release gets fixes.

## What protects you

- The service listens only on this computer (127.0.0.1). A device reaches it through `adb`, which you allowed on the
  device. On a cable without USB debugging it reaches it only after you press **Connect** and allow it on the device,
  and then only for its own picture and the requests of the app.
- Every request to the service needs a secret that only your user account can read. Other accounts, web pages and
  other apps on the device are refused.
- Each picture has its own key. The panel gives it to the WayBeam app when it starts the picture, and the service
  sends no picture and accepts no touch or key press without it.
- Sound, the clipboard and files from the device are off until you switch them on for a device. Touch and keys are on
  while a picture runs; you can switch them off for each device.
- On Android 5 and 6, and over the older `adb tcpip`, others may be able to read a picture's key. Touch and the
  clipboard stay off there.
- Nothing is sent to anybody. The check for new versions is off until you switch it on; it then asks GitHub for the
  list of releases.

## What does not

- Programs that run under your own account can do what you can do, also with WayBeam.
- While a picture runs with files switched on, other apps on the device can put files into your Downloads folder;
  they never replace one there.
- USB debugging gives a computer that you allowed full access to the device. Allow it only for your own computers and
  switch it off when you do not need it.
- `waybeam deps touch install` lets every program of your account imitate a touch screen or a keyboard. On GNOME 43
  and newer, KDE Plasma 6 and Sway, WayBeam needs it only for the pressure of a pen, or with the EVDI driver.
- Over `adb`, pictures travel through its connection. Wireless debugging encrypts it; the older `adb tcpip` does
  not.
