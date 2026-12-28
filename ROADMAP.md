# Roadmap

- [x] Temaval i Settings: System / Ljust / Mörkt (System som standard). Sparas och slår igenom direkt.
- [x] Usage på mobilen, även för en VM (v0.8.0: daemonen läser kvoten och svarar på `Usage`, så telefonen behöver inte köra kommandon).
- [x] ~~Köra godtyckliga kommandon på VM:en från telefonen.~~ Struket 2026-12-22: byggs inte. Telefonens nyckel förblir begränsad till SimpleCodings tjänst; be en agent köra kommandot och godkänn det på telefonen.
- [x] Summarize-knappen ska finnas även i mobilappen (samma funktion som på datorn). (v0.9.0)
- [x] Visa sändtid (klockslag) för varje meddelande i mobilappen, och på desktop om det inte redan finns. (v0.9.0, desktop saknade det och har fått det)
- [x] Chatta från mobilen i en chatt som körs på datorn (datorn måste vara igång): mobilen ska kunna öppna en befintlig chatt, se historiken, skicka meddelanden och se svaren live. (v0.10.0, via daemonen på VM:en; datorn kör turen med chattens egna inställningar)
- [x] Visa sub agents som huvudagenten har startat i mobilappen, på samma sätt som på desktop. (v0.11.0: kort i chatten, Helpers-lista och detaljvy, live; även för datorns chattar)
- [x] Starta nya chattar från mobilen: välj en dator som just nu kör SimpleCode (datorn måste vara igång) och starta en ny chatt där. (v0.12.0: bara datorns egna projekt; Full access kräver en inställning på datorn)
- [x] Sidoagentens anteckningar ska skickas automatiskt till huvudagenten medan den jobbar, utan att huvudagenten först måste bli helt klar och användaren gå in i appen. (v0.13.0: Claude får dem mitt i arbetet; Codex/Antigravity när turen är klar, automatiskt, även utan öppen app för VM-chattar)
- [x] Meddelandekö på mobil och desktop: användaren kan skicka meddelanden medan AI:n jobbar, de läggs i en kö, och man kan välja att force-skicka ett meddelande direkt. (v0.13.0: synlig kö med Send now och Remove, likadan på mobil och desktop)
- [x] Godkänn/neka verktygsbegäran från modellen (t.ex. köra gh) direkt i mobilappen: visa begäran med knappar för Godkänn/Neka och skicka svaret till agenten. (v0.14.0: Approve/Deny-kort på datorn och Android för Claude, *Always allow* per chatt, nekas efter 15 min utan svar)
- [x] Kompakta verktygsrader i chatten: visa bara det agenten gör just nu plus agentens egna texter. Verktygsanropen (Bash, TaskStop osv.) mellan meddelandena fälls ihop till en lista som kan fällas ut för att se allt. (v0.16.0, desktop och mobil)
- [x] Lägg till projekt på VM: i mappväljaren ska man kunna skapa en ny mapp i den mapp man står i (desktop och mobil). (v0.16.0: ny på desktop, fanns redan på mobilen)
- [x] Agentlistan under en chatt (desktop och mobil): två utfällbara grupper, "In progress" (agenter som jobbar nu, utfälld automatiskt) och "Done" (klara, hopfälld). (v0.17.0)
- [x] Sidoagentens textfält ska radbryta vid kanten och växa på höjden, som det vanliga textfältet (desktop och mobil). (v0.17.0)
- [x] Push-notiser till telefonen även för chattar som körs på datorn (idag bara VM-chattar, eftersom daemonen bara notisar för chattar den själv kör). Skrivbordsappen meddelar daemonen när en chatt frågar om lov, har en plan klar, blir klar eller misslyckas, med chattens titel och id; daemonen skickar via samma Firebase. 5-minutersregeln ska fortsätta gälla, besvarade frågor ska inte notisas, och ett tryck på notisen ska öppna datorns chatt i mobilappen. Kräver att datorn är på och ansluten. Uppdatera `docs/PUSH.md`.
