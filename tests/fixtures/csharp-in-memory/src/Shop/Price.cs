namespace Shop;

public static class Price
{
    // Eleven changes to the initializer each need a new copy of the code
    // and a control. Together they cross EF Core's limit of 20 providers.
    static readonly int Rate = 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1 + 1;
    public static int Annual(int n) => n * Rate;
}
