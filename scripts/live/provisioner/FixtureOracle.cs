using System.Globalization;
using System.Security.Cryptography;
using System.Text.Json;
using Microsoft.Data.SqlClient;
using MyDmsVn.Server.Infrastructure.Operations;

internal static class FixtureOracle
{
    private const string Oracle = "rd_live_oracle";
    private const string FileName = "oracle-connection.txt";

    internal static async Task PrepareAsync(SqlConnectionStringBuilder admittedAdmin, string privateDir)
    {
        if (!(await new SqlWeb5SchemaCompatibilityChecker(admittedAdmin.ConnectionString)
            .CheckAsync(CancellationToken.None)).IsCompatible)
            throw new InvalidOperationException("Oracle requires exact schema 13.");
        var path = Path.Combine(privateDir, FileName);
        if (File.Exists(path)) return;
        var password = "Rd1!" + Convert.ToHexString(RandomNumberGenerator.GetBytes(24));
        await using (var connection = new SqlConnection(admittedAdmin.ConnectionString))
        {
            await connection.OpenAsync();
            await using var command = new SqlCommand($"""
                SET XACT_ABORT ON;
                BEGIN TRANSACTION;
                CREATE LOGIN [{Oracle}] WITH PASSWORD='{password}', CHECK_POLICY=ON;
                CREATE USER [{Oracle}] FOR LOGIN [{Oracle}];
                GRANT SELECT (ActorUserId,OperationId) ON dbo.WebOperationJournal TO [{Oracle}];
                GRANT SELECT (WarehouseId,ProductId,Quantity,InventoryValue) ON dbo.StockBalances TO [{Oracle}];
                GRANT SELECT (WarehouseId,ProductId,LedgerId) ON dbo.StockLedger TO [{Oracle}];
                COMMIT TRANSACTION;
                """, connection);
            await command.ExecuteNonQueryAsync();
        }
        var options = new SqlConnectionStringBuilder(admittedAdmin.ConnectionString)
        {
            UserID = Oracle, Password = password, ApplicationName = "Rust Desktop Fixture Read-Only Oracle",
        };
        await using (var connection = new SqlConnection(options.ConnectionString))
        {
            await connection.OpenAsync();
            await using var probe = new SqlCommand("""
                SELECT CASE WHEN
                    ISNULL(IS_SRVROLEMEMBER('sysadmin'),0) <> 0 OR
                    ISNULL(IS_ROLEMEMBER('db_owner'),0) <> 0 OR
                    ISNULL(IS_ROLEMEMBER('db_datawriter'),0) <> 0 OR
                    ISNULL(IS_ROLEMEMBER('db_datareader'),0) <> 0 OR
                    ISNULL(HAS_PERMS_BY_NAME(DB_NAME(),'DATABASE','CONTROL'),0) <> 0 OR
                    ISNULL(HAS_PERMS_BY_NAME('dbo.Users','OBJECT','SELECT'),0) <> 0 OR
                    ISNULL(HAS_PERMS_BY_NAME('dbo.WebOperationJournal','OBJECT','SELECT','ResultBytes','COLUMN'),0) <> 0
                THEN 1 ELSE 0 END;
                """, connection);
            if (Convert.ToInt32(await probe.ExecuteScalarAsync()) != 0)
                throw new InvalidOperationException("Oracle exceeded its read-only grants.");
        }
        File.WriteAllText(path, options.ConnectionString);
    }

    internal static async Task PrintStatsAsync(string privateDir, string database, int port, Guid? operationId)
    {
        var options = new SqlConnectionStringBuilder(File.ReadAllText(Path.Combine(privateDir, FileName)));
        if (options.DataSource != $"tcp:127.0.0.1,{port}" || options.InitialCatalog != database ||
            options.UserID != Oracle || options.IntegratedSecurity || options.TrustServerCertificate ||
            options.Encrypt != SqlConnectionEncryptOption.Mandatory ||
            options.ServerCertificate != Path.Combine(privateDir, "sql-server-cert.pem"))
            throw new InvalidOperationException("Oracle connection failed loopback and pinned TLS admission.");

        var ids = JsonSerializer.Deserialize<Dictionary<string, int>>(
            File.ReadAllText(Path.Combine(privateDir, "seed-ids.json")))!;
        await using var connection = new SqlConnection(options.ConnectionString);
        await connection.OpenAsync();
        await using var operations = new SqlCommand("""
            SELECT COUNT_BIG(OperationId) FROM dbo.WebOperationJournal
            WHERE ActorUserId=@writer AND (@operation IS NULL OR OperationId=@operation);
            """, connection);
        operations.Parameters.AddWithValue("@writer", ids["writerUserId"]);
        operations.Parameters.Add("@operation", System.Data.SqlDbType.UniqueIdentifier).Value =
            (object?)operationId ?? DBNull.Value;
        var operationCount = Convert.ToInt64(await operations.ExecuteScalarAsync());

        var stocks = new List<object>();
        foreach (var warehouseId in new[] { ids["warehouseId"], ids["secondWarehouseId"] })
        {
            await using var stock = new SqlCommand("""
                SELECT b.Quantity,b.InventoryValue,
                    (SELECT COUNT_BIG(LedgerId) FROM dbo.StockLedger WHERE WarehouseId=@warehouse AND ProductId=@product)
                FROM (SELECT @warehouse AS WarehouseId,@product AS ProductId) p
                LEFT JOIN dbo.StockBalances b ON b.WarehouseId=p.WarehouseId AND b.ProductId=p.ProductId;
                """, connection);
            stock.Parameters.AddWithValue("@warehouse", warehouseId);
            stock.Parameters.AddWithValue("@product", ids["productId"]);
            await using var row = await stock.ExecuteReaderAsync();
            if (!await row.ReadAsync()) throw new InvalidOperationException("Missing oracle result.");
            stocks.Add(new
            {
                warehouseId,
                productId = ids["productId"],
                balanceRowExists = !row.IsDBNull(0),
                quantity = row.IsDBNull(0) ? null : row.GetDecimal(0).ToString("0.0000", CultureInfo.InvariantCulture),
                inventoryValue = row.IsDBNull(1) ? null : row.GetDecimal(1).ToString("0.0000", CultureInfo.InvariantCulture),
                ledgerRows = row.GetInt64(2),
            });
        }
        Console.WriteLine(JsonSerializer.Serialize(new { operationCount, stock = stocks }));
    }
}
