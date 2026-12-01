# MerchMix Tasks

A local task management app for the MerchMix assessment. Admin creates and assigns tasks, and James Bond sees his assignments after signing in with an email code.

## Run locally

Use stable Rust, Node.js 22.12 or later, npm, OpenSSL, curl, and jq. From the repo root, create a local environment file once.

```sh
(
  umask 077
  set -eo noclobber
  {
    sed '/=$/d' .env.example
    for key in JWT_SECRET CODE_SECRET DEV_TOKEN ADMIN_PASSWORD JAMES_PASSWORD; do
      secret=$(openssl rand -hex 32)
      printf '%s=%s\n' "$key" "$secret"
    done
  } > .env
)
```

Keep `.env` private. Start the backend in one terminal. SQLx applies the migrations when the API starts.

```sh
set -a
. ./.env
set +a
cargo run --locked --manifest-path backend/Cargo.toml
```

Start the frontend in another terminal from the repo root.

```sh
npm ci --prefix frontend
npm run dev --prefix frontend
```

Open the loopback URL printed by Vite, usually `http://127.0.0.1:5173`. Vite proxies auth and task requests to the Rust API. Seed and email-log requests go directly to the API.

## Validate

1. In a third terminal, load the local settings and seed both accounts.

   ```sh
   set -a
   . ./.env
   set +a
   API="http://127.0.0.1:$PORT"
   curl -fsS -X POST "$API/seed/users" -H "Authorization: Bearer $DEV_TOKEN"
   ```

2. Sign in as `admin@example.com` using `ADMIN_PASSWORD`. After clicking **Continue**, read the current code and enter it in the UI.

   ```sh
   curl -fsS "$API/dev/email-logs/latest" \
     -H "Authorization: Bearer $DEV_TOKEN" | jq -r '.code'
   ```

3. Create five tasks. Give the first three high, medium, and low priority respectively. Select those three and click **Assign to James Bond**.
4. Sign out, then sign in as `jamesbond@example.com` using `JAMES_PASSWORD`. Retrieve James’s code with the same command and verify it.
5. Check that James sees exactly three tasks. Click **Try creating a task** and check for `403 Forbidden`. The first read after assignment shows **Cache miss** and `cache.hit = false`. Click **Refresh tasks** to see **Cache hit** and `cache.hit = true`.

The API uses SQLite and an in-memory cache per user. Assignment clears entries for the previous and new assignees. A restart clears the entire cache. Run a single API process against the database so every assignment invalidates the same cache.

Both servers bind to loopback. The API stores code digests in SQLite and keeps the latest plaintext development email in memory for its five-minute window. The seed endpoint is idempotent. Existing users retain their stored passwords when seeded again.

## Tests

```sh
cargo test --locked --manifest-path backend/Cargo.toml
cargo fmt --manifest-path backend/Cargo.toml --check
cargo clippy --locked --manifest-path backend/Cargo.toml --all-targets -- -D warnings
npm run build --prefix frontend
```

To run just the API test that checks cache miss, hit, and invalidation after assignment, use the following command.

```sh
cargo test --locked --manifest-path backend/Cargo.toml admin_assigns_three_and_staff_reads_only_their_cached_tasks
```

## Final API response

`GET /tasks/view-my-tasks` using James Bond’s bearer token, after refreshing the task list.

```json
{
  "user": {
    "email": "jamesbond@example.com",
    "role": "staff"
  },
  "tasks": [
    {
      "id": 1,
      "title": "Review supplier quote",
      "description": "",
      "status": "todo",
      "priority": "high",
      "assigned_to": "jamesbond@example.com"
    },
    {
      "id": 2,
      "title": "Check packaging samples",
      "description": "",
      "status": "todo",
      "priority": "medium",
      "assigned_to": "jamesbond@example.com"
    },
    {
      "id": 3,
      "title": "Update catalog notes",
      "description": "",
      "status": "todo",
      "priority": "low",
      "assigned_to": "jamesbond@example.com"
    }
  ],
  "summary": {
    "total_assigned_tasks": 3
  },
  "cache": {
    "hit": true
  }
}
```

## Screenshots

- [Admin created five tasks and assigned three](docs/screenshots/admin-tasks.png)
- [James Bond’s three tasks showing `cache.hit = true`](docs/screenshots/staff-tasks.png)
