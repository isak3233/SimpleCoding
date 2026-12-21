# Roadmap

- [x] Temaval i Settings: System / Ljust / Mörkt (System som standard). Sparas och slår igenom direkt.
- [x] Usage på mobilen, även för en VM (v0.8.0: daemonen läser kvoten och svarar på `Usage`, så telefonen behöver inte köra kommandon).
- [ ] Köra godtyckliga kommandon på VM:en från telefonen. Väntar på beslut: telefonens nyckel är i dag begränsad (`command="/bin/false"`, bara daemonporten), och en generell kommandokörning tar bort den spärren.
- [x] Summarize-knappen ska finnas även i mobilappen (samma funktion som på datorn). (v0.9.0)
- [x] Visa sändtid (klockslag) för varje meddelande i mobilappen, och på desktop om det inte redan finns. (v0.9.0, desktop saknade det och har fått det)
- [x] Chatta från mobilen i en chatt som körs på datorn (datorn måste vara igång): mobilen ska kunna öppna en befintlig chatt, se historiken, skicka meddelanden och se svaren live. (v0.10.0, via daemonen på VM:en; datorn kör turen med chattens egna inställningar)
- [x] Visa sub agents som huvudagenten har startat i mobilappen, på samma sätt som på desktop. (v0.11.0: kort i chatten, Helpers-lista och detaljvy, live; även för datorns chattar)
- [ ] Starta nya chattar från mobilen: välj en dator som just nu kör SimpleCode (datorn måste vara igång) och starta en ny chatt där.
- [ ] Sidoagentens anteckningar ska skickas automatiskt till huvudagenten medan den jobbar, utan att huvudagenten först måste bli helt klar och användaren gå in i appen.
- [ ] Meddelandekö på mobil och desktop: användaren kan skicka meddelanden medan AI:n jobbar, de läggs i en kö, och man kan välja att force-skicka ett meddelande direkt.
