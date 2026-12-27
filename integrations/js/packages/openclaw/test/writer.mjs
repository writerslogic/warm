import { Store } from "../dist/store.mjs";

const store = new Store(process.argv[2], "main");
for (let n = 0; n < 5; n++) await store.remember(`note ${n} from the command line`);
await store.close();
