<p align="center"><img src="desain/logo.svg" width="112" alt="Logo Laci: laci biru yang tersenyum"></p>

<h1 align="center">Laci</h1>

<p align="center">File manager Windows yang cepat, open source.<br>
Cari, rapikan, ubah PDF dan gambar, lalu kirim ke HP atau laptop lain. Tanpa akun, tanpa cloud, tanpa iklan.</p>

<p align="center"><a href="https://github.com/laci-app/laci-desktop/releases/latest"><b>Download untuk Windows</b></a> · <a href="https://github.com/laci-app/laci-mobile/releases/latest"><b>Download untuk Android</b></a></p>

<picture><source media="(prefers-color-scheme: dark)" srcset="desain/layar-gelap.png"><img src="desain/layar-terang.png" alt="Laci menampilkan sebuah folder kantor: pohon folder di kiri, folder dan file di kanan"></picture>

*Laci is a fast, open source file manager for Windows with PDF, picture and archive tools, and encrypted transfer to phones and other laptops. Written in Rust and Slint. The app is in Indonesian.*

## Install

1. Download `laci-setup.exe` dari [halaman rilis](https://github.com/laci-app/laci-desktop/releases/latest).
2. Buka, lalu tekan **Install**. Laci muncul di menu Start dan pencarian Windows, hanya untuk akunmu, tanpa izin administrator. Filenya belum ditandatangani, jadi Windows SmartScreen bisa memperingatkan. Kalau ragu, cocokkan SHA-256-nya dengan yang tertulis di halaman rilis, atau build sendiri dari source code ini.
3. Untuk kirim ke HP atau laptop lain, Windows Firewall bertanya sekali. Izinkan untuk jaringan pribadi.

Update: buka `laci-setup.exe` yang baru, Laci boleh sedang terbuka. Uninstall: **Settings > Apps > Laci**. File dan setelanmu tetap ada.

Tidak mau install? `laci.exe` dari halaman yang sama langsung jalan dari mana saja, juga dari flashdisk.

Dibuat untuk Windows 11. Windows 10 belum diuji.

> Laci masih versi awal. Backup file yang penting.

## Fitur

- **Melihat:** kartu folder dan tabel, semua dalam tabel, atau ikon (4 ukuran, juga dengan Ctrl+roda). Urutkan menurut nama, tanggal diubah atau dibuat, jenis, ukuran. Kelompokkan, filter, tab, panel detail dengan pratinjau.
- **Samping:** pohon folder yang ikut terbuka ke folder yang sedang dilihat, folder yang di-pin, drive, HP yang tersambung lewat Link to Windows, dan "Dari HP" (semua file yang masuk dari HP dan laptop lain).
- **Mencari:** nama file di semua drive tetap, langsung saat mengetik, atau di folder ini saja. Kata di dalam Word, Excel, PowerPoint, PDF, dan teks.
- **Mengolah file:** salin, potong, tempel, tempel sebagai shortcut, gandakan, ganti nama (juga banyak sekaligus), file Word/Excel/PowerPoint/teks baru, hapus, hapus permanen, undo dan redo. Buka dengan aplikasi lain (juga folder: Terminal, Zed, VS Code, dan yang didaftarkan program lain di Windows), edit, cetak, bagikan, jalankan sebagai administrator, properti, dan menu lengkap Windows.
- **Seret:** ke dan dari aplikasi lain, ke folder, ke tempat di samping, atau ke jalur folder. Ctrl menyalin, Shift memindah, Alt membuat shortcut.
- **Edit PDF:** susun ulang, putar, hapus, dan tambah halaman. Tulis teks, taruh tanda tangan atau stempel. Buka dan simpan dengan kata sandi (AES-128, karena pembaca PDF Windows tidak bisa membuka AES-256 buatan lopdf). Hasilnya selalu file baru.
- **PDF lainnya:** gabung, pisah, ambil atau susun ulang halaman, kecilkan, gambar ke PDF, PDF ke gambar.
- **Gambar:** kecilkan, ubah ukuran, ubah format (juga dari HEIC dan AVIF), putar, jadikan wallpaper.
- **Word, Excel, PowerPoint:** jadikan PDF. Perlu Office di laptop itu.
- **Video dan suara:** kecilkan video, ubah ke MP4, ambil suaranya, ubah ke MP3 atau WAV. Memakai pengubah milik Windows.
- **Arsip:** buat ZIP (juga dengan kata sandi, AES-256), 7z, TAR. Extract ZIP, 7z, RAR, TAR, GZ, ISO (selain ZIP memakai `tar.exe` milik Windows).
- **Beres-beres:** file kembar, file terbesar, kelompokkan menurut jenis.
- **Kirim lewat HP atau laptop:** scan QR, atau buka alamatnya di browser dan ketik kode 6 angka. Kirim dan ambil file, teks dua arah, dan foto dokumen yang diluruskan jadi PDF.
- **Kirim ke laptop:** langsung dari menu klik kanan ke Laci di laptop lain. Kode cukup sekali.
- **Aplikasi Android** ([laci-mobile](https://github.com/laci-app/laci-mobile)): "Bagikan ke Laci" dari aplikasi mana pun, ambil file, teks, foto dokumen, dan **File di laptop**: buka folder dan drive laptop, cari, lalu ambil. Hanya baca.
- **Pengaturan:** terang, gelap, atau ikut Windows. Ekstensi file, file tersembunyi, kotak centang, kolom jenis, baris rapat, panel detail.

## Tombol

| Tombol | Guna |
| --- | --- |
| Ctrl+F, F3, `/` | cari |
| Ctrl+L, F4, Alt+D | ketik alamat folder |
| Ctrl+C / X / V / D | salin, potong, tempel, gandakan |
| Ctrl+Z / Y | undo, redo |
| F2, Delete, Shift+Delete | ganti nama, hapus, hapus permanen |
| Ctrl+Shift+N, Ctrl+N | folder baru, jendela baru |
| Ctrl+T / W / Tab | tab baru, tutup, pindah tab |
| Alt+panah, Backspace | kembali, maju, naik |
| Alt+Enter, Alt+P, Shift+F10 | properti, panel detail, menu lengkap Windows |
| F5, F11 | refresh, layar penuh |
| ketik huruf | melompat ke nama itu |

## Cara kerja yang perlu diketahui

- **Pencarian melewati** Windows, Program Files, ProgramData, AppData, node_modules, .git (`SKIP` di `src/index.rs`). Hasil paling banyak 300.
- **Kembali dari hasil pencarian:** folder yang dibuka dari hasil lalu Kembali menampilkan hasil yang sama, dengan kata, filter, dan posisi gulirnya. Sama untuk daftar file kembar dan file terbesar.
- **File kembar** dicari dari ukurannya, lalu dari tiga potongan kecil isinya. Hanya yang masih sama dibandingkan sampai byte terakhir.
- **Klik ganda** mengikuti kecepatan di setelan mouse Windows.
- **Alat PDF, gambar, dan arsip selalu membuat file baru.** File asli tidak pernah ditimpa. Kecuali Putar, yang dikerjakan Windows pada file itu sendiri.
- **Seret di dalam Laci = pindah kalau drive-nya sama, salin kalau beda. Dari aplikasi lain = salin.**
- **Font Segoe UI Variable** bawaan Windows, supaya tidak perlu download apa pun.
- **Jendela sempit (< 900 px)** menyembunyikan kolom Diubah serta tombol Potong dan Ganti nama. Keduanya tetap ada di menu.
- **Sambungan HP dan laptop** hanya hidup selama jendelanya terbuka, kecuali "Selalu siap menerima file" dinyalakan di Pengaturan. Alamatnya acak 128 bit, kodenya berganti setiap kali dipakai dan mati sesudah 5 kali salah.
- **Enkripsi:** aplikasi Android dan kirim antar laptop memakai TLS (`rustls`, `src/secure.rs`). Sertifikatnya buatan laptop sendiri dan diingat perangkat lain. Kode 6 angka membuktikan sertifikat itu angka demi angka, seperti Bluetooth, jadi orang di tengah hanya bisa menebak. **Lewat browser (kode QR) tetap HTTP tanpa enkripsi**, karena browser menolak sertifikat buatan sendiri. Browser hanya bisa mengambil file yang dipilih dan mengirim file, tidak bisa melihat isi laptop.
- **File di laptop dari HP** mati dari awal dan dinyalakan per HP di Pengaturan, HP dan laptop yang kenal. Yang terbuka: semua drive kecuali drive jaringan, dan di halaman pertama 5 file yang terakhir dibuka serta folder yang di-pin. Yang tertutup: file tersembunyi (termasuk AppData, tempat kata sandi browser) dan nama yang diawali titik (`.ssh`, `.env`). `src/look.rs` hanya punya perintah melihat dan membaca. Hanya lewat sambungan terenkripsi.
- **Servernya ditulis sendiri** (`src/http.rs`). `tiny_http` 0.12 memesan memori sebesar yang diklaim pengirim, jadi siapa pun di Wi-Fi yang sama bisa mematikan aplikasi.
- **Title bar** hanya berisi logo, warnanya sama dengan aplikasi. Windows 10 tidak mengenal warna itu dan memakai warnanya sendiri.

## Hasil uji (25 Desember 2026, laptop pengembang)

| Uji | Hasil |
| --- | --- |
| Folder 10.000 file, gulir cepat | sekitar 95 fps, RAM 77 MB |
| 500 foto, gulir pertama / ulang | 41-96 fps / sekitar 90 fps, RAM 92 MB |
| Mengolah gambar | RAM puncak 166 MB (diukur pada versi malam) |
| 707.000 nama file | terbaca 2,5 detik (sesudah cache Windows hangat), pencarian 20-155 ms (versi malam) |
| Jendela muncul | sekitar 0,2 detik |
| Seret ke Excel, dari aplikasi lain ke Laci | lolos pada versi malam, belum diulang |
| Salin 3 GB lalu dibatalkan | asli utuh, tidak ada sisa (versi malam) |
| Tukar file dengan HP Android lewat kabel (adb), 60 MB | isi sama persis (versi malam) |
| "Terbaru", 1.526 shortcut di laptop pengembang | 0,35 detik di belakang layar (dulu 1,6 detik sebelum muncul), daftar terakhir langsung tampil |
| Office ke PDF (dokumen kecil) | 4-10 detik per file, termasuk membuka Office |
| Video 8 detik 1080p, tiga hasil sekaligus | 3,3 detik |
| Kirim antar Laci | lolos di satu komputer (localhost) |
| Aplikasi Android di POCO X3 Pro (Android 12), Wi-Fi 2,4 GHz | cari laptop, kode, ambil, bagikan, foto dokumen jadi PDF: lolos. 8 foto 2,3 MB berturut-turut: semua sampai, 3-12 detik per foto |
| Kirim 10 MB dari HP lewat Wi-Fi, terenkripsi, tiga kali | 9-16 detik, isi sama persis |
| Kirim 60 MB dari HP (sebelum ada enkripsi) | 2 detik lewat kabel; lewat Wi-Fi 40 detik sampai 2 menit, sekali putus di tengah |
| File di laptop dari POCO (folder uji lewat kabel) | buka folder dan drive, cari, ambil: isi sama persis |
| File di laptop, drive asli, dari komputer yang sama | cari nama di semua drive 0,05-0,3 detik. Folder tersembunyi, `.ssh`, perangkat tanpa izin, dan perintah mengubah file: ditolak |
| Semua data antara POCO dan laptop direkam lalu dicari isinya | nama file, isi file, nama HP, dan perintah tidak terbaca |
| Sertifikat lain, kode salah, kunci lewat jalur terbuka | ditolak (tes otomatis di kedua sisi) |
| Sambungan sengaja diputus di 20 MB | HP mengulang sendiri dari awal, isi sama persis |

## Belum diuji

- Aplikasi Android di HP selain POCO X3 Pro, dan ketepatan sudut kertas pada foto dokumen sungguhan.
- Kirim **antar dua laptop** melalui Wi-Fi. Windows Firewall akan bertanya saat pertama kali; di laptop kantor tanpa hak admin izin ini mungkin tidak bisa diberikan.
- Mencetak, jadikan wallpaper, memilih tujuan di jendela Bagikan, putar, keluarkan flashdisk, drive jaringan, kosongkan Recycle Bin: perintah Windows-nya sudah ada, tetapi sengaja tidak dijalankan di laptop pengembang.
- Aturan seret yang baru (Ctrl, Shift, Alt, ke samping) belum dicoba dengan mouse sungguhan.
- WhatsApp desktop, OneDrive, laptop lain, Windows 10, pembaca layar.

## Belum bisa

- Seret dengan tombol kanan belum memunculkan menu.
- Isi Recycle Bin, format drive, dan riwayat versi dibuka di jendela milik Windows.
- 7z dan RAR berkata sandi, mengubah tulisan yang sudah ada di dalam PDF. PDF hasil scan tidak punya teks, jadi tidak ikut pencarian isi.
- Saat PDF digabung, daftar isi (bookmark) dan kolom isian formulir hanya ikut dari file pertama.
- Teks yang ditulis di PDF hanya huruf Latin. Halaman dari PDF terkunci yang ditambahkan ke PDF lain ikut tersimpan tanpa kunci.
- `laci.exe` dan `laci-setup.exe` belum ditandatangani, jadi SmartScreen bisa memperingatkan di laptop lain.
- Sesudah uninstall, satu salinan program (sekitar 28 MB) tertinggal di folder Temp sampai Windows membersihkannya, karena program yang sedang jalan tidak bisa menghapus dirinya sendiri.
- Belum ada update otomatis.

## Build sendiri

Perlu [Rust](https://rustup.rs) 1.97 atau lebih baru dan Build Tools for Visual Studio (C++).

    cargo run --release                          # versi sebenarnya
    cargo build --profile fast                   # saat mengembangkan
    cargo test --profile fast
    cargo clippy --all-targets --profile fast
    python desain/logo.py                        # semua ikon, dari satu gambar
    python lisensi.py                            # daftar lisensi pustaka

`laci.exe <folder>` langsung membuka folder itu.

`laci-setup.exe` adalah salinan `laci.exe`: nama yang memuat "setup" membuka jendela install. Untuk banyak laptop, tanpa jendela: `laci-setup.exe --diam` (tambah `--desktop` untuk ikon di Desktop), dan `laci.exe --copot --diam`.

Laptop dan HP harus memakai versi sambungan yang sama. Kalau percakapan di antara keduanya berubah, naikkan `VERSION` di `src/laptop.rs` **dan** di `Laptop.java` milik laci-mobile.

## Keamanan

Menemukan celah? Jangan buat issue publik. Laporkan lewat [formulir privat](https://github.com/laci-app/laci-desktop/security/advisories/new).

## Lisensi

[GPL-3.0](LICENSE). Boleh dipakai, dipelajari, diubah, dan dibagikan. Versi ubahan yang dibagikan harus tetap open source dengan lisensi yang sama.

Slint dipakai dengan lisensi GPL-3.0. Lisensi semua pustaka lain ada di `LISENSI-PUSTAKA.txt` pada setiap rilis.

<a href="https://slint.dev"><img src="https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg" width="140" alt="Made with Slint"></a>
